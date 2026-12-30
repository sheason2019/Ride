//! SQLite-backed conversation storage (`conversation.db`) with WAL durability,
//! indexed lookups, extension state storage, and FTS5 trigram search.

use super::types::{InboxEntry, Record, Spent, State, Status};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::Path;
use uuid::Uuid;

pub const DB_FILE: &str = "conversation.db";

const SHORT_QUERY_SCAN_CAP: u64 = 50_000;
const SHORT_QUERY_CHUNK: u64 = 500;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConversationMeta {
    pub epoch: String,
    pub seq: u64,
    pub row_count: u64,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
    pub spent: Spent,
    pub recovery_count: u32,
    pub recovery_window_at: Option<i64>,
}

impl ConversationMeta {
    #[cfg(test)]
    pub fn new() -> Self {
        Self {
            epoch: Uuid::new_v4().to_string(),
            ..Self::default()
        }
    }
}

pub(crate) struct DbConn {
    conn: std::sync::Mutex<Option<Connection>>,
}

fn open_connection(path: &str) -> Result<Connection, String> {
    let in_memory = path == ":memory:";
    let conn = if in_memory {
        Connection::open_in_memory().map_err(|err| err.to_string())?
    } else {
        let fs_path = Path::new(path);
        if let Some(parent) = fs_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
        #[cfg(target_arch = "wasm32")]
        let c = Connection::open_with_flags_and_vfs(fs_path, flags, "unix-none")
            .map_err(|err| err.to_string())?;
        #[cfg(not(target_arch = "wasm32"))]
        let c = Connection::open_with_flags(fs_path, flags).map_err(|err| err.to_string())?;
        c
    };
    if !in_memory {
        #[cfg(target_arch = "wasm32")]
        conn.execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )
        .map_err(|err| err.to_string())?;
        #[cfg(not(target_arch = "wasm32"))]
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(|err| err.to_string())?;
    }
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(|err| err.to_string())?;
    Ok(conn)
}

pub fn role_to_i64(role: crate::contract::Role) -> i64 {
    use crate::contract::Role;
    match role {
        Role::User => 0,
        Role::Assistant => 1,
        Role::ToolResult => 2,
        Role::System => 3,
    }
}

pub fn state_to_i64(state: State) -> i64 {
    match state {
        State::Done => 0,
        State::Writing => 1,
        State::Cut => 2,
    }
}

pub fn extract_searchable_text(record: &Record) -> String {
    use crate::contract::{ContentBlock, ToolResultBlock};
    let mut parts = Vec::new();
    for block in &record.prompt.content {
        match block {
            ContentBlock::Text(text) if !text.is_empty() => parts.push(text.clone()),
            ContentBlock::ToolCall(call) => {
                if !call.name.is_empty() {
                    parts.push(call.name.clone());
                }
                if !call.input_json.is_empty() {
                    parts.push(call.input_json.clone());
                }
            }
            ContentBlock::ToolResult(result) => {
                for inner in &result.content {
                    if let ToolResultBlock::Text(text) = inner
                        && !text.is_empty()
                    {
                        parts.push(text.clone());
                    }
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn encode_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|err| err.to_string())
}

fn decode_json<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|err| err.to_string())
}

impl DbConn {
    fn open_raw(path: &str) -> Result<Self, String> {
        Ok(Self {
            conn: std::sync::Mutex::new(Some(open_connection(path)?)),
        })
    }

    pub fn close(&self) {
        let _ = self.conn.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.as_ref().ok_or("sqlite connection closed")?;
        f(conn)
    }

    fn with_conn_mut<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.as_mut().ok_or("sqlite connection closed")?;
        f(conn)
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let path_str = path.to_string_lossy().replace('\\', "/");
        let conn = Self::open_raw(&path_str)?;
        conn.init_schema()?;
        Ok(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Self::open_raw(":memory:")?;
        conn.init_schema()?;
        Ok(conn)
    }

    pub fn read_state_only(path: &Path) -> Option<Status> {
        if !path.is_file() {
            return None;
        }
        let path_str = path.to_string_lossy().replace('\\', "/");
        let conn = open_connection(&path_str).ok()?;
        let raw: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'state'", [], |r| {
                r.get(0)
            })
            .optional()
            .ok()??;
        serde_json::from_str::<Option<Status>>(&raw).ok().flatten()
    }

    fn init_schema(&self) -> Result<(), String> {
        self.with_conn(|conn| {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS meta (
                    key   TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS extensions (
                    namespace  TEXT PRIMARY KEY,
                    value_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS records (
                    idx           INTEGER PRIMARY KEY,
                    id            TEXT    NOT NULL UNIQUE,
                    seq           INTEGER NOT NULL,
                    role          INTEGER NOT NULL,
                    state         INTEGER NOT NULL,
                    is_compaction INTEGER NOT NULL DEFAULT 0,
                    kept_from_id  TEXT,
                    created_at    TEXT    NOT NULL,
                    payload       TEXT    NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_records_seq ON records(seq);
                CREATE INDEX IF NOT EXISTS idx_records_compaction ON records(is_compaction, state, idx);
                CREATE INDEX IF NOT EXISTS idx_records_writing ON records(role, idx) WHERE state = 1;
                CREATE VIRTUAL TABLE IF NOT EXISTS records_fts USING fts5(
                    body,
                    content='',
                    contentless_delete=1,
                    tokenize='trigram'
                );",
            )
            .map_err(|err| err.to_string())
        })
    }

    pub fn load_meta(&self) -> Result<ConversationMeta, String> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT key, value FROM meta")
                .map_err(|err| err.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|err| err.to_string())?;
            let mut meta = ConversationMeta::default();
            let mut has_row_count = false;
            for row in rows {
                let (key, val) = row.map_err(|err| err.to_string())?;
                match key.as_str() {
                    "epoch" => meta.epoch = val,
                    "seq" => meta.seq = val.parse().map_err(|e| format!("bad seq: {e}"))?,
                    "row_count" => {
                        meta.row_count = val.parse().map_err(|e| format!("bad row_count: {e}"))?;
                        has_row_count = true;
                    }
                    "inbox" => meta.inbox = decode_json(&val)?,
                    "state" => meta.state = decode_json(&val)?,
                    "spent" => meta.spent = decode_json(&val)?,
                    "recovery_count" => {
                        meta.recovery_count = val
                            .parse()
                            .map_err(|e| format!("bad recovery_count: {e}"))?;
                    }
                    "recovery_window_at" => meta.recovery_window_at = decode_json(&val)?,
                    _ => {}
                }
            }
            if meta.epoch.is_empty() {
                meta.epoch = Uuid::new_v4().to_string();
            }
            if !has_row_count {
                let derived: i64 = conn
                    .query_row("SELECT COALESCE(MAX(idx) + 1, 0) FROM records", [], |r| {
                        r.get(0)
                    })
                    .map_err(|err| err.to_string())?;
                meta.row_count = u64::try_from(derived).unwrap_or(0);
            }
            Ok(meta)
        })
    }

    pub fn record_at(&self, idx: u64) -> Option<Record> {
        let idx_i = i64::try_from(idx).ok()?;
        let raw = self
            .with_conn(|conn| {
                conn.query_row("SELECT payload FROM records WHERE idx = ?1", [idx_i], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
                .map_err(|err| err.to_string())
            })
            .ok()??;
        serde_json::from_str(&raw).ok()
    }

    pub fn place_of(&self, id: &str) -> Option<u64> {
        let idx = self
            .with_conn(|conn| {
                conn.query_row("SELECT idx FROM records WHERE id = ?1", [id], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()
                .map_err(|err| err.to_string())
            })
            .ok()??;
        u64::try_from(idx).ok()
    }

    pub fn owner_row(&self, idx: u64) -> Option<u64> {
        let idx_i = i64::try_from(idx).ok()?;
        let found = self
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT MAX(idx) FROM records WHERE idx <= ?1 AND role != 2",
                    [idx_i],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .map_err(|err| err.to_string())
            })
            .ok()??;
        u64::try_from(found).ok()
    }

    pub fn last_created_at(&self) -> Option<String> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT created_at FROM records ORDER BY idx DESC LIMIT 1",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|err| err.to_string())
        })
        .ok()?
    }

    pub fn last_writing_visible(&self) -> Option<(u64, Record)> {
        let (idx, raw) = self
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT idx, payload FROM records WHERE state = 1 AND role != 2 ORDER BY idx DESC LIMIT 1",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(|err| err.to_string())
            })
            .ok()??;
        let idx_u = u64::try_from(idx).ok()?;
        let rec: Record = serde_json::from_str(&raw).ok()?;
        Some((idx_u, rec))
    }

    pub fn recent_writing_tools(&self) -> Vec<(u64, Record)> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT idx, payload FROM records WHERE state = 1 AND role = 2 ORDER BY idx DESC LIMIT 32",
                )
                .map_err(|err| err.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map_err(|err| err.to_string())?;
            Ok(rows
                .filter_map(Result::ok)
                .filter_map(|(idx, raw)| {
                    Some((u64::try_from(idx).ok()?, serde_json::from_str(&raw).ok()?))
                })
                .collect())
        })
        .unwrap_or_default()
    }

    pub fn trailing_rows(&self, limit: u64, before_idx: Option<u64>) -> Vec<(u64, Record)> {
        self.with_conn(|conn| {
            let rows: Vec<(i64, String)> = match before_idx {
                Some(bound) => {
                    let Ok(b) = i64::try_from(bound) else {
                        return Ok(Vec::new());
                    };
                    let mut stmt = conn
                        .prepare("SELECT idx, payload FROM records WHERE idx < ?1 ORDER BY idx DESC LIMIT ?2")
                        .map_err(|err| err.to_string())?;
                    stmt.query_map([b, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                        .map_err(|err| err.to_string())?
                        .filter_map(Result::ok)
                        .collect()
                }
                None => {
                    let mut stmt = conn
                        .prepare("SELECT idx, payload FROM records ORDER BY idx DESC LIMIT ?1")
                        .map_err(|err| err.to_string())?;
                    stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                        .map_err(|err| err.to_string())?
                        .filter_map(Result::ok)
                        .collect()
                }
            };
            Ok(rows
                .into_iter()
                .filter_map(|(idx, raw)| {
                    Some((u64::try_from(idx).ok()?, serde_json::from_str(&raw).ok()?))
                })
                .collect())
        })
        .unwrap_or_default()
    }

    pub fn records_range_asc(
        &self,
        start_incl: u64,
        end_excl: Option<u64>,
    ) -> Vec<(usize, Record)> {
        let Ok(s) = i64::try_from(start_incl) else {
            return Vec::new();
        };
        let res = self.with_conn(|conn| {
            let rows: Vec<(i64, String)> = match end_excl {
                Some(e) => {
                    let Ok(e_i) = i64::try_from(e) else {
                        return Ok(Vec::new());
                    };
                    let mut stmt = conn
                        .prepare("SELECT idx, payload FROM records WHERE idx >= ?1 AND idx < ?2 ORDER BY idx ASC")
                        .map_err(|err| err.to_string())?;
                    stmt.query_map([s, e_i], |r| Ok((r.get(0)?, r.get(1)?)))
                        .map_err(|err| err.to_string())?
                        .filter_map(Result::ok)
                        .collect()
                }
                None => {
                    let mut stmt = conn
                        .prepare("SELECT idx, payload FROM records WHERE idx >= ?1 ORDER BY idx ASC")
                        .map_err(|err| err.to_string())?;
                    stmt.query_map([s], |r| Ok((r.get(0)?, r.get(1)?)))
                        .map_err(|err| err.to_string())?
                        .filter_map(Result::ok)
                        .collect()
                }
            };
            Ok(rows
                .into_iter()
                .filter_map(|(idx, raw)| {
                    Some((usize::try_from(idx).ok()?, serde_json::from_str(&raw).ok()?))
                })
                .collect())
        });
        res.unwrap_or_else(|err| {
            eprintln!("warning: records_range_asc query failed: {err}");
            Vec::new()
        })
    }

    pub fn context_records(&self) -> Vec<Record> {
        let comp = self
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT idx, kept_from_id FROM records WHERE is_compaction = 1 AND state = 0 ORDER BY idx DESC LIMIT 1",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(|err| err.to_string())
            })
            .ok();
        let Some(comp) = comp else {
            return Vec::new();
        };
        let Some((summary_idx, kept_from_id)) = comp else {
            return self
                .records_range_asc(0, None)
                .into_iter()
                .map(|(_, r)| r)
                .collect();
        };
        let summary_u64 = u64::try_from(summary_idx).unwrap_or(0);
        let kept_idx = kept_from_id
            .as_deref()
            .and_then(|id| self.place_of(id))
            .filter(|&k| k < summary_u64);

        let mut out = Vec::new();
        if let Some(summary) = self.record_at(summary_u64) {
            out.push(summary);
        }
        if let Some(kept) = kept_idx {
            let kept_rows = self
                .with_conn(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT payload FROM records WHERE idx >= ?1 AND idx < ?2 AND is_compaction = 0 ORDER BY idx ASC",
                        )
                        .map_err(|err| err.to_string())?;
                    Ok(stmt
                        .query_map([kept as i64, summary_idx], |r| r.get::<_, String>(0))
                        .map_err(|err| err.to_string())?
                        .filter_map(Result::ok)
                        .filter_map(|raw| serde_json::from_str::<Record>(&raw).ok())
                        .collect::<Vec<_>>())
                })
                .unwrap_or_else(|err| {
                    eprintln!("warning: context_records kept query failed: {err}");
                    Vec::new()
                });
            out.extend(kept_rows);
        }
        for (_, rec) in self.records_range_asc(summary_u64 + 1, None) {
            out.push(rec);
        }
        out
    }

    pub fn page_before(
        &self,
        before: Option<&str>,
        limit: u32,
        row_count: u64,
    ) -> Result<Vec<Record>, String> {
        let end = match before {
            Some(record) => self
                .place_of(record)
                .ok_or_else(|| format!("record `{record}` is not in this history"))?,
            None => row_count,
        };
        let start = end.saturating_sub(u64::from(limit));
        Ok(self
            .records_range_asc(start, Some(end))
            .into_iter()
            .map(|(_, r)| r)
            .collect())
    }

    pub fn fetch_page(&self, start: u64, limit: usize) -> Vec<(usize, Record)> {
        if limit == 0 {
            return Vec::new();
        }
        let aligned_start = self.owner_row(start).unwrap_or(start).min(start);
        let raw_end = start.saturating_add(limit as u64);
        let next_vis = i64::try_from(raw_end)
            .ok()
            .and_then(|end_i| {
                self.with_conn(|conn| {
                    conn.query_row(
                        "SELECT MIN(idx) FROM records WHERE idx >= ?1 AND role != 2",
                        [end_i],
                        |r| r.get::<_, Option<i64>>(0),
                    )
                    .map_err(|err| err.to_string())
                })
                .ok()
                .flatten()
            })
            .and_then(|idx| u64::try_from(idx).ok());
        self.records_range_asc(aligned_start, next_vis)
    }

    pub fn records_since_seq(&self, since_seq: u64) -> Vec<(usize, Record)> {
        let Ok(seq_i) = i64::try_from(since_seq) else {
            return Vec::new();
        };
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT idx, payload FROM records WHERE seq > ?1 ORDER BY idx ASC")
                .map_err(|err| err.to_string())?;
            Ok(stmt
                .query_map([seq_i], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|err| err.to_string())?
                .filter_map(Result::ok)
                .filter_map(|(idx, raw)| {
                    Some((usize::try_from(idx).ok()?, serde_json::from_str(&raw).ok()?))
                })
                .collect())
        })
        .unwrap_or_else(|err| {
            eprintln!("warning: records_since_seq query failed: {err}");
            Vec::new()
        })
    }

    pub fn search(&self, query: &str, limit: u32) -> Vec<Record> {
        let trimmed = query.trim();
        let cap = limit as usize;
        if trimmed.is_empty() || cap == 0 {
            return Vec::new();
        }
        if trimmed.chars().count() >= 3 {
            let escaped = format!("\"{}\"", trimmed.replace('"', "\"\""));
            return self
                .with_conn(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT r.payload FROM records_fts f
                             JOIN records r ON r.idx = f.rowid
                             WHERE records_fts MATCH ?1
                             ORDER BY r.idx DESC
                             LIMIT ?2",
                        )
                        .map_err(|err| err.to_string())?;
                    Ok(stmt
                        .query_map(params![escaped, i64::from(limit)], |r| {
                            r.get::<_, String>(0)
                        })
                        .map_err(|err| err.to_string())?
                        .filter_map(Result::ok)
                        .filter_map(|raw| serde_json::from_str(&raw).ok())
                        .collect())
                })
                .unwrap_or_default();
        }

        let needle = trimmed.to_lowercase();
        let mut hits = Vec::new();
        let mut scanned = 0u64;
        let mut cursor = None;
        while scanned < SHORT_QUERY_SCAN_CAP && hits.len() < cap {
            let chunk = self.trailing_rows(SHORT_QUERY_CHUNK, cursor);
            if chunk.is_empty() {
                break;
            }
            for (idx, rec) in chunk {
                cursor = Some(idx);
                scanned += 1;
                if extract_searchable_text(&rec)
                    .to_lowercase()
                    .contains(&needle)
                {
                    hits.push(rec);
                    if hits.len() >= cap {
                        break;
                    }
                }
            }
        }
        hits
    }

    pub fn get_ext(&self, namespace: &str) -> Result<Option<String>, String> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT value_json FROM extensions WHERE namespace = ?1",
                [namespace],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|err| err.to_string())
        })
    }

    pub fn set_ext(&self, namespace: &str, value_json: Option<&str>) -> Result<(), String> {
        self.with_conn(|conn| {
            match value_json {
                None => {
                    conn.execute("DELETE FROM extensions WHERE namespace = ?1", [namespace])
                        .map_err(|err| err.to_string())?;
                }
                Some(json) => {
                    conn.execute(
                        "INSERT OR REPLACE INTO extensions(namespace, value_json) VALUES(?1, ?2)",
                        params![namespace, json],
                    )
                    .map_err(|err| err.to_string())?;
                }
            }
            Ok(())
        })
    }

    pub fn flush_batch(
        &self,
        meta: Option<&ConversationMeta>,
        dirty: &BTreeMap<u64, (u64, Record)>,
    ) -> Result<(), String> {
        if meta.is_none() && dirty.is_empty() {
            return Ok(());
        }
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(|err| err.to_string())?;
            if !dirty.is_empty() {
                let mut upsert_rec = tx
                    .prepare(
                        "INSERT OR REPLACE INTO records(idx, id, seq, role, state, is_compaction, kept_from_id, created_at, payload)
                         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    )
                    .map_err(|err| err.to_string())?;
                let mut delete_fts = tx
                    .prepare("DELETE FROM records_fts WHERE rowid = ?1")
                    .map_err(|err| err.to_string())?;
                let mut insert_fts = tx
                    .prepare("INSERT INTO records_fts(rowid, body) VALUES(?1, ?2)")
                    .map_err(|err| err.to_string())?;
                for (&idx, &(seq, ref rec)) in dirty {
                    let idx_i =
                        i64::try_from(idx).map_err(|_| "row index overflow".to_string())?;
                    let seq_i = i64::try_from(seq).unwrap_or(i64::MAX);
                    let is_compaction = i64::from(rec.is_compaction());
                    let kept_from = rec.kept_from();
                    let payload = encode_json(rec)?;
                    upsert_rec
                        .execute(params![
                            idx_i,
                            rec.id,
                            seq_i,
                            role_to_i64(rec.prompt.role),
                            state_to_i64(rec.state),
                            is_compaction,
                            kept_from,
                            rec.created_at,
                            payload,
                        ])
                        .map_err(|err| err.to_string())?;
                    if rec.state != State::Writing {
                        delete_fts.execute([idx_i]).map_err(|err| err.to_string())?;
                        let body = extract_searchable_text(rec);
                        if !body.is_empty() {
                            insert_fts
                                .execute(params![idx_i, body])
                                .map_err(|err| err.to_string())?;
                        }
                    }
                }
            }

            if let Some(m) = meta {
                let mut upsert_meta = tx
                    .prepare("INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)")
                    .map_err(|err| err.to_string())?;
                for (k, v) in [
                    ("epoch", m.epoch.clone()),
                    ("seq", m.seq.to_string()),
                    ("row_count", m.row_count.to_string()),
                    ("inbox", encode_json(&m.inbox)?),
                    ("state", encode_json(&m.state)?),
                    ("spent", encode_json(&m.spent)?),
                    ("recovery_count", m.recovery_count.to_string()),
                    ("recovery_window_at", encode_json(&m.recovery_window_at)?),
                ] {
                    upsert_meta
                        .execute(params![k, v])
                        .map_err(|err| err.to_string())?;
                }
            }

            tx.commit().map_err(|err| err.to_string())
        })
    }
}
