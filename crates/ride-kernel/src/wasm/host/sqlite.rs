//! Sandboxed host-backed SQLite connections scoped strictly to the calling
//! module's `/module` data directory (`ride:kernel/sqlite`).

use super::bindings::ride::kernel::sqlite::{self, SqlResult, SqlRow, SqlStmt, SqlValue};
use super::{HostState, ModuleTelemetry};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::{Value as SqliteValue, ValueRef};
use rusqlite::{Connection, params_from_iter};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wasmtime::component::Resource;

pub struct HostSqliteConn {
    conn: Connection,
    telemetry: Arc<ModuleTelemetry>,
    last_cache_bytes: i64,
}

impl HostSqliteConn {
    fn new(conn: Connection, telemetry: Arc<ModuleTelemetry>) -> Self {
        telemetry.inc_sqlite_conn();
        let mut this = Self {
            conn,
            telemetry,
            last_cache_bytes: 0,
        };
        this.refresh_cache_bytes();
        this
    }

    fn refresh_cache_bytes(&mut self) {
        // Estimate SQLite page cache occupancy via `PRAGMA cache_size` / `page_count`?
        // Even better: query SQLite's exact per-connection cache bytes via `sqlite3_db_status`.
        let current = sqlite_conn_cache_bytes(&self.conn);
        let delta = current.saturating_sub(self.last_cache_bytes);
        if delta != 0 {
            self.telemetry.adjust_sqlite_cache_bytes(delta);
            self.last_cache_bytes = current;
        }
    }
}

impl Drop for HostSqliteConn {
    fn drop(&mut self) {
        if self.last_cache_bytes != 0 {
            self.telemetry
                .adjust_sqlite_cache_bytes(-self.last_cache_bytes);
            self.last_cache_bytes = 0;
        }
        self.telemetry.dec_sqlite_conn();
    }
}

fn sqlite_conn_cache_bytes(conn: &Connection) -> i64 {
    let mut cur: std::ffi::c_int = 0;
    let mut hi: std::ffi::c_int = 0;
    // SAFETY: `conn.handle()` returns a valid `sqlite3*` owned by `conn` for the
    // duration of this call, and `cur`/`hi` are valid stack-allocated out-pointers.
    let rc = unsafe {
        rusqlite::ffi::sqlite3_db_status(
            conn.handle(),
            rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED,
            &mut cur,
            &mut hi,
            0,
        )
    };
    if rc == rusqlite::ffi::SQLITE_OK && cur > 0 {
        i64::from(cur)
    } else {
        0
    }
}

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
    let rel = if let Some(rest) = trimmed.strip_prefix("/module/") {
        rest
    } else if trimmed == "/module" {
        return Err("sqlite path must name a file under /module".into());
    } else if trimmed.starts_with('/') {
        return Err(format!(
            "sqlite path outside /module sandbox: {virtual_path}"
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
            "sqlite path escapes /module sandbox: {virtual_path}"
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
        let conn = open_conn(&self.module_ctx.sandbox_dir, &path)?;
        let tracked = HostSqliteConn::new(conn, Arc::clone(&self.telemetry));
        self.table.push(tracked).map_err(|err| err.to_string())
    }

    fn execute(
        &mut self,
        self_: Resource<HostSqliteConn>,
        sql: String,
        params: Vec<SqlValue>,
    ) -> Result<SqlResult, String> {
        let start = Instant::now();
        let entry = self.table.get_mut(&self_).map_err(|err| err.to_string())?;
        let res = run_stmt(&entry.conn, &sql, &params);
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        entry.telemetry.record_sqlite_queries(1, elapsed_ns);
        entry.refresh_cache_bytes();
        res
    }

    fn execute_batch(
        &mut self,
        self_: Resource<HostSqliteConn>,
        sql: String,
    ) -> Result<(), String> {
        let start = Instant::now();
        let entry = self.table.get_mut(&self_).map_err(|err| err.to_string())?;
        let res = entry
            .conn
            .execute_batch(&sql)
            .map_err(|err| err.to_string());
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        entry.telemetry.record_sqlite_queries(1, elapsed_ns);
        entry.refresh_cache_bytes();
        res
    }

    fn transaction(
        &mut self,
        self_: Resource<HostSqliteConn>,
        stmts: Vec<SqlStmt>,
    ) -> Result<Vec<SqlResult>, String> {
        let start = Instant::now();
        let stmt_count = u64::try_from(stmts.len().max(1)).unwrap_or(1);
        let entry = self.table.get_mut(&self_).map_err(|err| err.to_string())?;
        let res = (|| {
            let tx = entry.conn.transaction().map_err(|err| err.to_string())?;
            let mut results = Vec::with_capacity(stmts.len());
            for SqlStmt { sql, params } in stmts {
                results.push(run_stmt(&tx, &sql, &params)?);
            }
            tx.commit().map_err(|err| err.to_string())?;
            Ok(results)
        })();
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        entry
            .telemetry
            .record_sqlite_queries(stmt_count, elapsed_ns);
        entry.refresh_cache_bytes();
        res
    }

    fn backup_to(
        &mut self,
        self_: Resource<HostSqliteConn>,
        dest_path: String,
    ) -> Result<(), String> {
        let start = Instant::now();
        let host_dest = resolve_sandbox_path(&self.module_ctx.sandbox_dir, &dest_path)?;
        remove_db_files(&host_dest);
        let entry = self.table.get_mut(&self_).map_err(|err| err.to_string())?;
        let mut dst = Connection::open(&host_dest).map_err(|err| err.to_string())?;
        {
            let backup = rusqlite::backup::Backup::new(&entry.conn, &mut dst)
                .map_err(|err| err.to_string())?;
            backup
                .run_to_completion(128, Duration::ZERO, None)
                .map_err(|err| err.to_string())?;
        }
        dst.execute_batch("PRAGMA journal_mode = DELETE;")
            .map_err(|err| err.to_string())?;
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        entry.telemetry.record_sqlite_queries(1, elapsed_ns);
        entry.refresh_cache_bytes();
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
    fn sandbox_rejects_escape_paths_and_allows_module_relative() {
        let dir = TempDir::new().unwrap();
        let sandbox = dir.path();

        for bad in [
            "",
            "/module",
            "/",
            "/etc/passwd",
            "../outside.db",
            "/module/../outside.db",
            "C:\\evil.db",
            "a/../../outside.db",
        ] {
            assert!(
                resolve_sandbox_path(sandbox, bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        let resolved =
            resolve_sandbox_path(sandbox, "/module/agents/a1/conversation/conversation.db")
                .expect("module path resolves");
        assert!(resolved.starts_with(sandbox.canonicalize().unwrap()));
        assert!(resolved.ends_with("conversation.db"));
    }

    #[test]
    fn authorizer_blocks_attach_and_fts5_trigram_contentless_delete_works() {
        let dir = TempDir::new().unwrap();
        let conn = open_conn(dir.path(), "/module/agents/a1/conversation.db").unwrap();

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
        let src_path = resolve_sandbox_path(dir.path(), "/module/a/conversation.db").unwrap();
        let src = open_conn(dir.path(), "/module/a/conversation.db").unwrap();
        src.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);")
            .unwrap();
        src.execute("INSERT INTO meta(key, value) VALUES('epoch', 'e1')", [])
            .unwrap();

        let dst_path = resolve_sandbox_path(dir.path(), "/module/a/export.db").unwrap();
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
    fn sibling_modules_have_isolated_sqlite_databases() {
        let dir = TempDir::new().unwrap();
        let paths = crate::RidePaths::new(dir.path());
        let sandbox_a = paths.module_sandbox("local/mod-a");
        let sandbox_b = paths.module_sandbox("local/mod-b");
        assert_ne!(sandbox_a, sandbox_b);

        let conn_a = open_conn(&sandbox_a, "/module/state.db").unwrap();
        conn_a
            .execute_batch("CREATE TABLE kv(k TEXT PRIMARY KEY, v TEXT); INSERT INTO kv VALUES('secret', 'from-a');")
            .unwrap();

        let conn_b = open_conn(&sandbox_b, "/module/state.db").unwrap();
        let err = conn_b
            .query_row("SELECT v FROM kv WHERE k = 'secret'", [], |r| {
                r.get::<_, String>(0)
            })
            .expect_err("module B must not see module A's sqlite table or rows");
        assert!(err.to_string().contains("no such table"), "{err}");
    }
}
