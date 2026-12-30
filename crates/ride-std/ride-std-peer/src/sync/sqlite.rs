//! Peer-side lightweight SQLite replica store (`conversation.db`).
//! Keeps only cached viewport records and metadata; search, recovery,
//! and extension state stay solely on the Central agent microservice.

use crate::contract::{InboxEntry, RecordEntry, Role, Spent, Status};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub(crate) struct ReplicaMeta {
    pub epoch: String,
    pub seq: u64,
    pub row_count: u64,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
    pub spent: Spent,
}

pub(crate) struct PeerDb {
    inner: std::sync::Mutex<Option<Connection>>,
}

impl PeerDb {
    pub fn open_path(path: &Path) -> Result<Self, String> {
        let conn = if path.as_os_str() == ":memory:" {
            Connection::open_in_memory().map_err(|e| e.to_string())?
        } else {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
            #[cfg(target_arch = "wasm32")]
            let c = Connection::open_with_flags_and_vfs(path, flags, "unix-none")
                .map_err(|e| e.to_string())?;
            #[cfg(not(target_arch = "wasm32"))]
            let c = Connection::open_with_flags(path, flags).map_err(|e| e.to_string())?;
            #[cfg(target_arch = "wasm32")]
            c.execute_batch(
                "PRAGMA locking_mode = EXCLUSIVE;
                 PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA cache_size = -1000;",
            )
            .map_err(|e| e.to_string())?;
            #[cfg(not(target_arch = "wasm32"))]
            c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
                .map_err(|e| e.to_string())?;
            c
        };
        conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA temp_store = MEMORY;")
            .map_err(|e| e.to_string())?;
        let db = Self {
            inner: std::sync::Mutex::new(Some(conn)),
        };
        db.ensure_schema()?;
        Ok(db)
    }

    pub fn close(&self) {
        let _ = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.as_ref().ok_or("peer sqlite connection closed")?;
        f(conn)
    }

    fn with_conn_mut<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.as_mut().ok_or("peer sqlite connection closed")?;
        f(conn)
    }

    fn ensure_schema(&self) -> Result<(), String> {
        self.with_conn(|conn| {
            conn.execute_batch(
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
            .map_err(|e| e.to_string())
        })
    }

    pub fn read_meta(&self) -> Result<ReplicaMeta, String> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT k, v FROM peer_meta")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?;
            let mut meta = ReplicaMeta::default();
            for row in rows {
                let (k, v) = row.map_err(|e| e.to_string())?;
                match k.as_str() {
                    "epoch" => meta.epoch = v,
                    "seq" => meta.seq = v.parse().unwrap_or(0),
                    "row_count" => meta.row_count = v.parse().unwrap_or(0),
                    "inbox" => meta.inbox = from_json(&v)?,
                    "state" => meta.state = from_json(&v)?,
                    "spent" => meta.spent = from_json(&v)?,
                    _ => {}
                }
            }
            Ok(meta)
        })
    }

    pub fn get_row(&self, idx: u64) -> Option<RecordEntry> {
        let i = i64::try_from(idx).ok()?;
        let raw = self
            .with_conn(|conn| {
                conn.query_row("SELECT payload FROM peer_rows WHERE idx = ?1", [i], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()??;
        serde_json::from_str(&raw).ok()
    }

    pub fn index_of(&self, id: &str) -> Option<u64> {
        let idx = self
            .with_conn(|conn| {
                conn.query_row("SELECT idx FROM peer_rows WHERE id = ?1", [id], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()??;
        u64::try_from(idx).ok()
    }

    pub fn visible_owner(&self, idx: u64) -> Option<u64> {
        let i = i64::try_from(idx).ok()?;
        let found = self
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT MAX(idx) FROM peer_rows WHERE idx <= ?1 AND role != 2",
                    [i],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .map_err(|e| e.to_string())
            })
            .ok()??;
        u64::try_from(found).ok()
    }

    pub fn attached_results(&self, idx: u64) -> Vec<RecordEntry> {
        let Ok(start_i) = i64::try_from(idx) else {
            return Vec::new();
        };
        self.with_conn(|conn| {
            let bound: Option<i64> = conn
                .query_row(
                    "SELECT MIN(idx) FROM peer_rows WHERE idx > ?1 AND role != 2",
                    [start_i],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let rows: Vec<(i64, String)> = match bound {
                Some(end_i) => {
                    let mut stmt = conn
                        .prepare("SELECT idx, payload FROM peer_rows WHERE idx > ?1 AND idx < ?2 AND role = 2 ORDER BY idx ASC")
                        .map_err(|e| e.to_string())?;
                    stmt.query_map([start_i, end_i], |r| Ok((r.get(0)?, r.get(1)?)))
                        .map_err(|e| e.to_string())?
                        .filter_map(Result::ok)
                        .collect()
                }
                None => {
                    let mut stmt = conn
                        .prepare("SELECT idx, payload FROM peer_rows WHERE idx > ?1 AND role = 2 ORDER BY idx ASC")
                        .map_err(|e| e.to_string())?;
                    stmt.query_map([start_i], |r| Ok((r.get(0)?, r.get(1)?)))
                        .map_err(|e| e.to_string())?
                        .filter_map(Result::ok)
                        .collect()
                }
            };
            let mut results = Vec::with_capacity(rows.len());
            for (expected, (row_idx, raw)) in (start_i + 1..).zip(rows) {
                if row_idx != expected {
                    break;
                }
                if let Ok(entry) = serde_json::from_str(&raw) {
                    results.push(entry);
                }
            }
            Ok(results)
        })
        .unwrap_or_default()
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
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if replace_all {
                tx.execute("DELETE FROM peer_rows", [])
                    .map_err(|e| e.to_string())?;
            } else if let Some(cut) = truncate_from {
                let cut_i = i64::try_from(cut).unwrap_or(i64::MAX);
                tx.execute("DELETE FROM peer_rows WHERE idx >= ?1", [cut_i])
                    .map_err(|e| e.to_string())?;
            }
            if !dirty_rows.is_empty() {
                let mut stmt = tx
                    .prepare(
                        "INSERT OR REPLACE INTO peer_rows(idx, id, role, payload) VALUES(?1, ?2, ?3, ?4)",
                    )
                    .map_err(|e| e.to_string())?;
                for (&idx, rec) in dirty_rows {
                    let idx_i = i64::try_from(idx).map_err(|_| "row index overflow".to_string())?;
                    let payload = to_json(rec)?;
                    stmt.execute(params![idx_i, rec.id, role_num(rec.prompt.role), payload])
                        .map_err(|e| e.to_string())?;
                }
            }
            if let Some(m) = meta {
                let mut stmt = tx
                    .prepare("INSERT OR REPLACE INTO peer_meta(k, v) VALUES(?1, ?2)")
                    .map_err(|e| e.to_string())?;
                for (k, v) in [
                    ("epoch", m.epoch.clone()),
                    ("seq", m.seq.to_string()),
                    ("row_count", m.row_count.to_string()),
                    ("inbox", to_json(&m.inbox)?),
                    ("state", to_json(&m.state)?),
                    ("spent", to_json(&m.spent)?),
                ] {
                    stmt.execute(params![k, v]).map_err(|e| e.to_string())?;
                }
            }
            tx.commit().map_err(|e| e.to_string())
        })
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

fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| e.to_string())
}

fn from_json<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|e| e.to_string())
}
