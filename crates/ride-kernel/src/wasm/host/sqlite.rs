//! Sandboxed host-backed SQLite connections scoped strictly to the calling
//! module's `/bundle` data directory (`ride:kernel/sqlite`).

use super::HostState;
use super::bindings::ride::kernel::sqlite::{self, SqlResult, SqlRow, SqlStmt, SqlValue};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::{Value as SqliteValue, ValueRef};
use rusqlite::{Connection, params_from_iter};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use wasmtime::component::Resource;

pub struct HostSqliteConn(pub(crate) Connection);

fn resolve_sandbox_path(sandbox_dir: &Path, virtual_path: &str) -> Result<PathBuf, String> {
    let trimmed = virtual_path.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return Err("sqlite path must not be empty".into());
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!(
            "invalid sqlite path inside sandbox: {virtual_path}"
        ));
    }
    let rel = if let Some(rest) = trimmed.strip_prefix("/bundle/") {
        rest
    } else if trimmed == "/bundle" {
        return Err("sqlite path must name a file under /bundle".into());
    } else if trimmed.starts_with('/') {
        return Err(format!(
            "sqlite path outside /bundle sandbox: {virtual_path}"
        ));
    } else {
        trimmed.as_str()
    };

    let mut clean = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "invalid sqlite path inside sandbox: {virtual_path}"
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("sqlite path must name a file".into());
    }

    let host_path = sandbox_dir.join(&clean);
    let parent = host_path
        .parent()
        .ok_or_else(|| format!("sqlite path missing parent: {virtual_path}"))?;
    std::fs::create_dir_all(sandbox_dir).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    let canon_sandbox = sandbox_dir.canonicalize().map_err(|err| err.to_string())?;
    let canon_parent = parent.canonicalize().map_err(|err| err.to_string())?;
    if !canon_parent.starts_with(&canon_sandbox) {
        return Err(format!(
            "sqlite path escapes /bundle sandbox: {virtual_path}"
        ));
    }
    let file_name = host_path
        .file_name()
        .ok_or_else(|| format!("sqlite path missing file name: {virtual_path}"))?;
    Ok(canon_parent.join(file_name))
}

fn configure_connection(conn: &mut Connection, in_memory: bool) -> Result<(), String> {
    if !in_memory {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )
        .map_err(|err| err.to_string())?;
    }
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(|err| err.to_string())?;
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .map_err(|err| err.to_string())?;
    Ok(())
}

fn open_conn(sandbox_dir: &Path, virtual_path: &str) -> Result<Connection, String> {
    let in_memory = virtual_path == ":memory:";
    let mut conn = if in_memory {
        Connection::open_in_memory().map_err(|err| err.to_string())?
    } else {
        let host_path = resolve_sandbox_path(sandbox_dir, virtual_path)?;
        Connection::open(&host_path).map_err(|err| err.to_string())?
    };
    configure_connection(&mut conn, in_memory)?;
    Ok(conn)
}

fn to_rusqlite_value(value: &SqlValue) -> SqliteValue {
    match value {
        SqlValue::Null => SqliteValue::Null,
        SqlValue::Integer(n) => SqliteValue::Integer(*n),
        SqlValue::Real(f) => SqliteValue::Real(*f),
        SqlValue::Text(s) => SqliteValue::Text(s.clone()),
        SqlValue::Blob(b) => SqliteValue::Blob(b.clone()),
    }
}

fn from_rusqlite_value(value: ValueRef<'_>) -> SqlValue {
    match value {
        ValueRef::Null => SqlValue::Null,
        ValueRef::Integer(n) => SqlValue::Integer(n),
        ValueRef::Real(f) => SqlValue::Real(f),
        ValueRef::Text(bytes) => SqlValue::Text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => SqlValue::Blob(bytes.to_vec()),
    }
}

fn run_stmt(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<SqlResult, String> {
    let bound: Vec<SqliteValue> = params.iter().map(to_rusqlite_value).collect();
    let mut stmt = conn.prepare(sql).map_err(|err| err.to_string())?;
    let cols = stmt.column_count();
    if cols > 0 {
        let mut rows_cursor = stmt
            .query(params_from_iter(bound.iter()))
            .map_err(|err| err.to_string())?;
        let mut rows = Vec::new();
        while let Some(row) = rows_cursor.next().map_err(|err| err.to_string())? {
            let mut values = Vec::with_capacity(cols);
            for i in 0..cols {
                let val = row.get_ref(i).map_err(|err| err.to_string())?;
                values.push(from_rusqlite_value(val));
            }
            rows.push(SqlRow { values });
        }
        Ok(SqlResult {
            rows,
            rows_affected: 0,
        })
    } else {
        let affected = stmt
            .execute(params_from_iter(bound.iter()))
            .map_err(|err| err.to_string())?;
        Ok(SqlResult {
            rows: Vec::new(),
            rows_affected: u64::try_from(affected).unwrap_or(0),
        })
    }
}

fn remove_db_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        let _ = std::fs::remove_file(path.with_file_name(format!("{name}-wal")));
        let _ = std::fs::remove_file(path.with_file_name(format!("{name}-shm")));
    }
}

impl sqlite::Host for HostState {}

impl sqlite::HostConnection for HostState {
    fn open(&mut self, path: String) -> Result<Resource<HostSqliteConn>, String> {
        let conn = open_conn(&self.bundle_ctx.sandbox_dir, &path)?;
        self.table
            .push(HostSqliteConn(conn))
            .map_err(|err| err.to_string())
    }

    fn execute(
        &mut self,
        self_: Resource<HostSqliteConn>,
        sql: String,
        params: Vec<SqlValue>,
    ) -> Result<SqlResult, String> {
        let conn = self.table.get(&self_).map_err(|err| err.to_string())?;
        run_stmt(&conn.0, &sql, &params)
    }

    fn execute_batch(
        &mut self,
        self_: Resource<HostSqliteConn>,
        sql: String,
    ) -> Result<(), String> {
        let conn = self.table.get(&self_).map_err(|err| err.to_string())?;
        conn.0.execute_batch(&sql).map_err(|err| err.to_string())
    }

    fn transaction(
        &mut self,
        self_: Resource<HostSqliteConn>,
        stmts: Vec<SqlStmt>,
    ) -> Result<Vec<SqlResult>, String> {
        let conn = self.table.get_mut(&self_).map_err(|err| err.to_string())?;
        let tx = conn.0.transaction().map_err(|err| err.to_string())?;
        let mut results = Vec::with_capacity(stmts.len());
        for SqlStmt { sql, params } in stmts {
            results.push(run_stmt(&tx, &sql, &params)?);
        }
        tx.commit().map_err(|err| err.to_string())?;
        Ok(results)
    }

    fn backup_to(
        &mut self,
        self_: Resource<HostSqliteConn>,
        dest_path: String,
    ) -> Result<(), String> {
        let host_dest = resolve_sandbox_path(&self.bundle_ctx.sandbox_dir, &dest_path)?;
        remove_db_files(&host_dest);
        let src = self.table.get(&self_).map_err(|err| err.to_string())?;
        let mut dst = Connection::open(&host_dest).map_err(|err| err.to_string())?;
        {
            let backup =
                rusqlite::backup::Backup::new(&src.0, &mut dst).map_err(|err| err.to_string())?;
            backup
                .run_to_completion(128, Duration::ZERO, None)
                .map_err(|err| err.to_string())?;
        }
        dst.execute_batch("PRAGMA journal_mode = DELETE;")
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    fn drop(&mut self, rep: Resource<HostSqliteConn>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn sandbox_rejects_escape_paths_and_allows_bundle_relative() {
        let dir = TempDir::new().unwrap();
        let sandbox = dir.path();

        for bad in [
            "",
            "/bundle",
            "/",
            "/etc/passwd",
            "../outside.db",
            "/bundle/../outside.db",
            "C:\\evil.db",
            "a/../../outside.db",
        ] {
            assert!(
                resolve_sandbox_path(sandbox, bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        let resolved =
            resolve_sandbox_path(sandbox, "/bundle/agents/a1/conversation/conversation.db")
                .expect("bundle path resolves");
        assert!(resolved.starts_with(sandbox.canonicalize().unwrap()));
        assert!(resolved.ends_with("conversation.db"));
    }

    #[test]
    fn authorizer_blocks_attach_and_fts5_trigram_contentless_delete_works() {
        let dir = TempDir::new().unwrap();
        let conn = open_conn(dir.path(), "/bundle/agents/a1/conversation.db").unwrap();

        let err = conn
            .execute_batch("ATTACH DATABASE ':memory:' AS other;")
            .expect_err("ATTACH must be blocked by authorizer");
        assert!(err.to_string().contains("not authorized"), "{err}");

        conn.execute_batch(
            "CREATE TABLE records(idx INTEGER PRIMARY KEY, payload TEXT NOT NULL);
             CREATE VIRTUAL TABLE records_fts USING fts5(
                 body, content='', contentless_delete=1, tokenize='trigram'
             );",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO records(idx, payload) VALUES (?1, ?2)",
            rusqlite::params![0i64, "重构 persist 引擎并支持全文检索"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO records_fts(rowid, body) VALUES (?1, ?2)",
            rusqlite::params![0i64, "重构 persist 引擎并支持全文检索"],
        )
        .unwrap();

        let hit: String = conn
            .query_row(
                "SELECT r.payload FROM records_fts f
                 JOIN records r ON r.idx = f.rowid
                 WHERE records_fts MATCH ?1",
                ["\"全文检索\""],
                |row| row.get(0),
            )
            .unwrap();
        assert!(hit.contains("全文检索"));

        conn.execute("DELETE FROM records_fts WHERE rowid = ?1", [0i64])
            .unwrap();
        let remaining: i64 = conn
            .query_row(
                "SELECT count(*) FROM records_fts WHERE records_fts MATCH ?1",
                ["\"全文检索\""],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn backup_produces_clean_standalone_database_without_wal() {
        let dir = TempDir::new().unwrap();
        let src_path = resolve_sandbox_path(dir.path(), "/bundle/a/conversation.db").unwrap();
        let src = open_conn(dir.path(), "/bundle/a/conversation.db").unwrap();
        src.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);")
            .unwrap();
        src.execute("INSERT INTO meta(key, value) VALUES('epoch', 'e1')", [])
            .unwrap();

        let dst_path = resolve_sandbox_path(dir.path(), "/bundle/a/export.db").unwrap();
        let mut dst = Connection::open(&dst_path).unwrap();
        {
            let backup = rusqlite::backup::Backup::new(&src, &mut dst).unwrap();
            backup.run_to_completion(64, Duration::ZERO, None).unwrap();
        }
        dst.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
        drop(dst);
        drop(src);

        assert!(src_path.exists());
        assert!(dst_path.exists());
        assert!(!dst_path.with_file_name("export.db-wal").exists());
        let check = Connection::open(&dst_path).unwrap();
        let epoch: String = check
            .query_row("SELECT value FROM meta WHERE key = 'epoch'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(epoch, "e1");
    }

    #[test]
    fn sibling_modules_in_same_bundle_have_isolated_sqlite_databases() {
        let dir = TempDir::new().unwrap();
        let paths = crate::RidePaths::new(dir.path());
        let sandbox_a = paths.module_sandbox("demo-bundle", "mod-a");
        let sandbox_b = paths.module_sandbox("demo-bundle", "mod-b");
        assert_ne!(sandbox_a, sandbox_b);

        let conn_a = open_conn(&sandbox_a, "/bundle/state.db").unwrap();
        conn_a
            .execute_batch("CREATE TABLE kv(k TEXT PRIMARY KEY, v TEXT); INSERT INTO kv VALUES('secret', 'from-a');")
            .unwrap();

        let conn_b = open_conn(&sandbox_b, "/bundle/state.db").unwrap();
        let err = conn_b
            .query_row("SELECT v FROM kv WHERE k = 'secret'", [], |r| {
                r.get::<_, String>(0)
            })
            .expect_err("module B must not see module A's sqlite table or rows");
        assert!(err.to_string().contains("no such table"), "{err}");
    }
}
