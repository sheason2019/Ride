//! Peer-side lightweight SQLite replica store (`conversation.db`).
//! Keeps only cached viewport records and metadata; search, recovery,
//! and extension state stay solely on the Center agent microservice.

use crate::ride::std_agent::events::{InboxEntry, RecordEntry, Spent, Status};
use crate::ride::std_provider::types::Role;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub(crate) struct ReplicaMeta {
    pub epoch: String,
    pub seq: u64,
    pub row_count: u64,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
    pub spent: Spent,
}

#[derive(Debug, Clone)]
pub(crate) enum PeerSqlVal {
    Int(i64),
    Text(String),
}

#[cfg(target_arch = "wasm32")]
mod conn_impl {
    use super::PeerSqlVal;
    use crate::ride::kernel::sqlite::{Connection, SqlStmt, SqlValue};
    use std::path::Path;
    use std::sync::Mutex;

    pub(crate) struct PeerDb {
        inner: Mutex<Option<Connection>>,
    }

    impl PeerDb {
        pub fn open_path(path: &Path) -> Result<Self, String> {
            let s = path.to_string_lossy().replace('\\', "/");
            let inner = Connection::open(&s)?;
            let db = Self {
                inner: Mutex::new(Some(inner)),
            };
            db.ensure_schema()?;
            Ok(db)
        }

        pub fn close(&self) {
            let _ = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
        }

        pub fn query(
            &self,
            sql: &str,
            params: &[PeerSqlVal],
        ) -> Result<Vec<Vec<PeerSqlVal>>, String> {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = guard.as_ref() else {
                return Err("peer sqlite connection closed".into());
            };
            let wit: Vec<SqlValue> = params
                .iter()
                .map(|p| match p {
                    PeerSqlVal::Int(n) => SqlValue::Integer(*n),
                    PeerSqlVal::Text(s) => SqlValue::Text(s.clone()),
                })
                .collect();
            let res = conn.execute(sql, &wit)?;
            Ok(res
                .rows
                .into_iter()
                .map(|row| {
                    row.values
                        .into_iter()
                        .filter_map(|v| match v {
                            SqlValue::Integer(n) => Some(PeerSqlVal::Int(n)),
                            SqlValue::Text(s) => Some(PeerSqlVal::Text(s)),
                            _ => None,
                        })
                        .collect()
                })
                .collect())
        }

        pub fn exec_batch(&self, sql: &str) -> Result<(), String> {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = guard.as_ref() else {
                return Err("peer sqlite connection closed".into());
            };
            conn.execute_batch(sql)
        }

        pub fn exec_tx(&self, stmts: Vec<(String, Vec<PeerSqlVal>)>) -> Result<(), String> {
            if stmts.is_empty() {
                return Ok(());
            }
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = guard.as_ref() else {
                return Err("peer sqlite connection closed".into());
            };
            let wit: Vec<SqlStmt> = stmts
                .into_iter()
                .map(|(sql, params)| SqlStmt {
                    sql,
                    params: params
                        .into_iter()
                        .map(|p| match p {
                            PeerSqlVal::Int(n) => SqlValue::Integer(n),
                            PeerSqlVal::Text(s) => SqlValue::Text(s),
                        })
                        .collect(),
                })
                .collect();
            conn.transaction(&wit)?;
            Ok(())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod conn_impl {
    use super::PeerSqlVal;
    use rusqlite::types::{Value as SqliteValue, ValueRef};
    use rusqlite::{Connection, params_from_iter};
    use std::path::Path;
    use std::sync::Mutex;

    pub(crate) struct PeerDb {
        inner: Mutex<Option<Connection>>,
    }

    fn run(
        conn: &Connection,
        sql: &str,
        params: &[PeerSqlVal],
    ) -> Result<Vec<Vec<PeerSqlVal>>, String> {
        let args: Vec<SqliteValue> = params
            .iter()
            .map(|p| match p {
                PeerSqlVal::Int(n) => SqliteValue::Integer(*n),
                PeerSqlVal::Text(s) => SqliteValue::Text(s.clone()),
            })
            .collect();
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let cols = stmt.column_count();
        if cols == 0 {
            stmt.execute(params_from_iter(args.iter()))
                .map_err(|e| e.to_string())?;
            return Ok(Vec::new());
        }
        let mut rows_cur = stmt
            .query(params_from_iter(args.iter()))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(r) = rows_cur.next().map_err(|e| e.to_string())? {
            let mut row = Vec::with_capacity(cols);
            for i in 0..cols {
                match r.get_ref(i).map_err(|e| e.to_string())? {
                    ValueRef::Integer(n) => row.push(PeerSqlVal::Int(n)),
                    ValueRef::Text(b) => {
                        row.push(PeerSqlVal::Text(String::from_utf8_lossy(b).into_owned()))
                    }
                    _ => {}
                }
            }
            out.push(row);
        }
        Ok(out)
    }

    impl PeerDb {
        pub fn open_path(path: &Path) -> Result<Self, String> {
            let conn = if path.as_os_str() == ":memory:" {
                Connection::open_in_memory().map_err(|e| e.to_string())?
            } else {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let c = Connection::open(path).map_err(|e| e.to_string())?;
                c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
                    .map_err(|e| e.to_string())?;
                c
            };
            conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA temp_store = MEMORY;")
                .map_err(|e| e.to_string())?;
            let db = Self {
                inner: Mutex::new(Some(conn)),
            };
            db.ensure_schema()?;
            Ok(db)
        }

        pub fn close(&self) {
            let _ = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
        }

        pub fn query(
            &self,
            sql: &str,
            params: &[PeerSqlVal],
        ) -> Result<Vec<Vec<PeerSqlVal>>, String> {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = guard.as_ref() else {
                return Err("peer sqlite connection closed".into());
            };
            run(conn, sql, params)
        }

        pub fn exec_batch(&self, sql: &str) -> Result<(), String> {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = guard.as_ref() else {
                return Err("peer sqlite connection closed".into());
            };
            conn.execute_batch(sql).map_err(|e| e.to_string())
        }

        pub fn exec_tx(&self, stmts: Vec<(String, Vec<PeerSqlVal>)>) -> Result<(), String> {
            if stmts.is_empty() {
                return Ok(());
            }
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = guard.as_mut() else {
                return Err("peer sqlite connection closed".into());
            };
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for (sql, params) in stmts {
                run(&tx, &sql, &params)?;
            }
            tx.commit().map_err(|e| e.to_string())
        }
    }
}

pub(crate) use conn_impl::PeerDb;

impl PeerSqlVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            Self::Int(_) => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Text(_) => None,
        }
    }
}

fn role_num(role: Role) -> i64 {
    match role {
        Role::User => 0,
        Role::Assistant => 1,
        Role::ToolResult => 2,
        Role::System => 3,
    }
}

impl PeerDb {
    fn ensure_schema(&self) -> Result<(), String> {
        self.exec_batch(
            "CREATE TABLE IF NOT EXISTS peer_meta (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS peer_rows (
                idx INTEGER PRIMARY KEY,
                id TEXT NOT NULL UNIQUE,
                role INTEGER NOT NULL,
                payload TEXT NOT NULL
            );",
        )
    }

    pub fn read_meta(&self) -> Result<ReplicaMeta, String> {
        let rows = self.query("SELECT k, v FROM peer_meta", &[])?;
        let mut meta = ReplicaMeta::default();
        for row in rows {
            let (Some(k), Some(v)) = (
                row.first().and_then(PeerSqlVal::as_str),
                row.get(1).and_then(PeerSqlVal::as_str),
            ) else {
                continue;
            };
            match k {
                "epoch" => meta.epoch = v.to_string(),
                "seq" => meta.seq = v.parse().unwrap_or(0),
                "row_count" => meta.row_count = v.parse().unwrap_or(0),
                "inbox" => meta.inbox = from_json(v)?,
                "state" => meta.state = from_json(v)?,
                "spent" => meta.spent = from_json(v)?,
                _ => {}
            }
        }
        Ok(meta)
    }

    pub fn get_row(&self, idx: u64) -> Option<RecordEntry> {
        let i = i64::try_from(idx).ok()?;
        let rows = self
            .query(
                "SELECT payload FROM peer_rows WHERE idx = ?1",
                &[PeerSqlVal::Int(i)],
            )
            .ok()?;
        let raw = rows.first()?.first()?.as_str()?;
        serde_json::from_str(raw).ok()
    }

    pub fn index_of(&self, id: &str) -> Option<u64> {
        let rows = self
            .query(
                "SELECT idx FROM peer_rows WHERE id = ?1",
                &[PeerSqlVal::Text(id.to_string())],
            )
            .ok()?;
        rows.first()?
            .first()?
            .as_int()
            .and_then(|n| u64::try_from(n).ok())
    }

    pub fn visible_owner(&self, idx: u64) -> Option<u64> {
        let i = i64::try_from(idx).ok()?;
        let rows = self
            .query(
                "SELECT MAX(idx) FROM peer_rows WHERE idx <= ?1 AND role != 2",
                &[PeerSqlVal::Int(i)],
            )
            .ok()?;
        rows.first()?
            .first()?
            .as_int()
            .and_then(|n| u64::try_from(n).ok())
    }

    pub fn attached_results(&self, idx: u64) -> Vec<RecordEntry> {
        let Ok(start_i) = i64::try_from(idx) else {
            return Vec::new();
        };
        let Ok(next_rows) = self.query(
            "SELECT MIN(idx) FROM peer_rows WHERE idx > ?1 AND role != 2",
            &[PeerSqlVal::Int(start_i)],
        ) else {
            return Vec::new();
        };
        let bound = next_rows
            .first()
            .and_then(|r| r.first())
            .and_then(PeerSqlVal::as_int);
        let rows = match bound {
            Some(end_i) => self
                .query(
                    "SELECT idx, payload FROM peer_rows WHERE idx > ?1 AND idx < ?2 AND role = 2 ORDER BY idx ASC",
                    &[PeerSqlVal::Int(start_i), PeerSqlVal::Int(end_i)],
                )
                .unwrap_or_default(),
            None => self
                .query(
                    "SELECT idx, payload FROM peer_rows WHERE idx > ?1 AND role = 2 ORDER BY idx ASC",
                    &[PeerSqlVal::Int(start_i)],
                )
                .unwrap_or_default(),
        };
        let mut results = Vec::with_capacity(rows.len());
        for (expected, row) in (start_i + 1..).zip(rows) {
            if row.first().and_then(PeerSqlVal::as_int) != Some(expected) {
                break;
            }
            if let Some(raw) = row.get(1).and_then(PeerSqlVal::as_str)
                && let Ok(entry) = serde_json::from_str(raw)
            {
                results.push(entry);
            }
        }
        results
    }

    pub fn commit_delta(
        &self,
        replace_all: bool,
        truncate_from: Option<u64>,
        dirty_rows: &BTreeMap<u64, RecordEntry>,
        meta: Option<&ReplicaMeta>,
    ) -> Result<(), String> {
        if !replace_all && truncate_from.is_none() && dirty_rows.is_empty() && meta.is_none() {
            return Ok(());
        }
        let mut batch: Vec<(String, Vec<PeerSqlVal>)> = Vec::new();
        if replace_all {
            batch.push(("DELETE FROM peer_rows".into(), Vec::new()));
        } else if let Some(cut) = truncate_from {
            let cut_i = i64::try_from(cut).unwrap_or(i64::MAX);
            batch.push((
                "DELETE FROM peer_rows WHERE idx >= ?1".into(),
                vec![PeerSqlVal::Int(cut_i)],
            ));
        }
        for (&idx, rec) in dirty_rows {
            let idx_i = i64::try_from(idx).map_err(|_| "row index overflow".to_string())?;
            let payload = to_json(rec)?;
            batch.push((
                "INSERT OR REPLACE INTO peer_rows(idx, id, role, payload) VALUES(?1, ?2, ?3, ?4)"
                    .into(),
                vec![
                    PeerSqlVal::Int(idx_i),
                    PeerSqlVal::Text(rec.id.clone()),
                    PeerSqlVal::Int(role_num(rec.prompt.role)),
                    PeerSqlVal::Text(payload),
                ],
            ));
        }
        if let Some(m) = meta {
            for (k, v) in [
                ("epoch", m.epoch.clone()),
                ("seq", m.seq.to_string()),
                ("row_count", m.row_count.to_string()),
                ("inbox", to_json(&m.inbox)?),
                ("state", to_json(&m.state)?),
                ("spent", to_json(&m.spent)?),
            ] {
                batch.push((
                    "INSERT OR REPLACE INTO peer_meta(k, v) VALUES(?1, ?2)".into(),
                    vec![PeerSqlVal::Text(k.into()), PeerSqlVal::Text(v)],
                ));
            }
        }
        self.exec_tx(batch)
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| e.to_string())
}

fn from_json<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|e| e.to_string())
}
