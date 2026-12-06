//! SQLite-backed conversation storage (`conversation.db`) with WAL durability,
//! indexed lookups, and FTS5 trigram full-text search (with bounded short-query
//! reverse-scan fallback).

use crate::types::{InboxEntry, Record, Spent, State, Status};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::Path;
use uuid::Uuid;

pub const DB_FILE: &str = "conversation.db";
pub const EXPORT_FILE: &str = "export.db";

const SHORT_QUERY_SCAN_CAP: u64 = 50_000;
const SHORT_QUERY_CHUNK: u64 = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum SqlVal {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlVal {
    pub(crate) fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }
}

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

#[cfg(target_arch = "wasm32")]
pub(crate) struct DbConn {
    conn: crate::ride::kernel::sqlite::Connection,
}

#[cfg(target_arch = "wasm32")]
mod backend {
    use super::*;
    use crate::ride::kernel::sqlite::{Connection, SqlStmt, SqlValue};

    fn to_wit(val: &SqlVal) -> SqlValue {
        match val {
            SqlVal::Null => SqlValue::Null,
            SqlVal::Int(n) => SqlValue::Integer(*n),
            SqlVal::Real(f) => SqlValue::Real(*f),
            SqlVal::Text(s) => SqlValue::Text(s.clone()),
            SqlVal::Blob(b) => SqlValue::Blob(b.clone()),
        }
    }

    fn from_wit(val: SqlValue) -> SqlVal {
        match val {
            SqlValue::Null => SqlVal::Null,
            SqlValue::Integer(n) => SqlVal::Int(n),
            SqlValue::Real(f) => SqlVal::Real(f),
            SqlValue::Text(s) => SqlVal::Text(s),
            SqlValue::Blob(b) => SqlVal::Blob(b),
        }
    }

    impl DbConn {
        pub fn open_raw(path: &str) -> Result<Self, String> {
            let conn = Connection::open(path)?;
            Ok(Self { conn })
        }

        pub fn execute(
            &self,
            sql: &str,
            params: &[SqlVal],
        ) -> Result<(Vec<Vec<SqlVal>>, u64), String> {
            let wit_params: Vec<SqlValue> = params.iter().map(to_wit).collect();
            let res = self.conn.execute(sql, &wit_params)?;
            let rows = res
                .rows
                .into_iter()
                .map(|r| r.values.into_iter().map(from_wit).collect())
                .collect();
            Ok((rows, res.rows_affected))
        }

        pub fn execute_batch(&self, sql: &str) -> Result<(), String> {
            self.conn.execute_batch(sql)
        }

        pub fn transaction(&self, stmts: Vec<(String, Vec<SqlVal>)>) -> Result<(), String> {
            if stmts.is_empty() {
                return Ok(());
            }
            let batch: Vec<SqlStmt> = stmts
                .into_iter()
                .map(|(sql, params)| SqlStmt {
                    sql,
                    params: params.iter().map(to_wit).collect(),
                })
                .collect();
            self.conn.transaction(&batch)?;
            Ok(())
        }

        pub fn backup_to(&self, dest: &Path) -> Result<(), String> {
            let dest_str = dest.to_string_lossy().replace('\\', "/");
            self.conn.backup_to(&dest_str)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct DbConn {
    conn: std::sync::Mutex<rusqlite::Connection>,
}

#[cfg(not(target_arch = "wasm32"))]
mod backend {
    use super::*;
    use rusqlite::types::{Value as SqliteValue, ValueRef};
    use rusqlite::{Connection, params_from_iter};
    use std::time::Duration;

    fn to_rusqlite(val: &SqlVal) -> SqliteValue {
        match val {
            SqlVal::Null => SqliteValue::Null,
            SqlVal::Int(n) => SqliteValue::Integer(*n),
            SqlVal::Real(f) => SqliteValue::Real(*f),
            SqlVal::Text(s) => SqliteValue::Text(s.clone()),
            SqlVal::Blob(b) => SqliteValue::Blob(b.clone()),
        }
    }

    fn from_rusqlite(val: ValueRef<'_>) -> SqlVal {
        match val {
            ValueRef::Null => SqlVal::Null,
            ValueRef::Integer(n) => SqlVal::Int(n),
            ValueRef::Real(f) => SqlVal::Real(f),
            ValueRef::Text(bytes) => SqlVal::Text(String::from_utf8_lossy(bytes).into_owned()),
            ValueRef::Blob(bytes) => SqlVal::Blob(bytes.to_vec()),
        }
    }

    fn run_stmt(
        conn: &Connection,
        sql: &str,
        params: &[SqlVal],
    ) -> Result<(Vec<Vec<SqlVal>>, u64), String> {
        let bound: Vec<SqliteValue> = params.iter().map(to_rusqlite).collect();
        let mut stmt = conn.prepare(sql).map_err(|err| err.to_string())?;
        let cols = stmt.column_count();
        if cols > 0 {
            let mut cursor = stmt
                .query(params_from_iter(bound.iter()))
                .map_err(|err| err.to_string())?;
            let mut rows = Vec::new();
            while let Some(row) = cursor.next().map_err(|err| err.to_string())? {
                let mut values = Vec::with_capacity(cols);
                for i in 0..cols {
                    values.push(from_rusqlite(
                        row.get_ref(i).map_err(|err| err.to_string())?,
                    ));
                }
                rows.push(values);
            }
            Ok((rows, 0))
        } else {
            let affected = stmt
                .execute(params_from_iter(bound.iter()))
                .map_err(|err| err.to_string())?;
            Ok((Vec::new(), u64::try_from(affected).unwrap_or(0)))
        }
    }

    impl DbConn {
        pub fn open_raw(path: &str) -> Result<Self, String> {
            let in_memory = path == ":memory:";
            let conn = if in_memory {
                Connection::open_in_memory().map_err(|err| err.to_string())?
            } else {
                let fs_path = Path::new(path);
                if let Some(parent) = fs_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
                }
                Connection::open(fs_path).map_err(|err| err.to_string())?
            };
            if !in_memory {
                conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
                    .map_err(|err| err.to_string())?;
            }
            conn.execute_batch(
                "PRAGMA foreign_keys = ON;
                 PRAGMA busy_timeout = 5000;
                 PRAGMA temp_store = MEMORY;",
            )
            .map_err(|err| err.to_string())?;
            Ok(Self {
                conn: std::sync::Mutex::new(conn),
            })
        }

        pub fn execute(
            &self,
            sql: &str,
            params: &[SqlVal],
        ) -> Result<(Vec<Vec<SqlVal>>, u64), String> {
            let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            run_stmt(&guard, sql, params)
        }

        pub fn execute_batch(&self, sql: &str) -> Result<(), String> {
            let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            guard.execute_batch(sql).map_err(|err| err.to_string())
        }

        pub fn transaction(&self, stmts: Vec<(String, Vec<SqlVal>)>) -> Result<(), String> {
            if stmts.is_empty() {
                return Ok(());
            }
            let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = guard.transaction().map_err(|err| err.to_string())?;
            for (sql, params) in stmts {
                run_stmt(&tx, &sql, &params)?;
            }
            tx.commit().map_err(|err| err.to_string())
        }

        pub fn backup_to(&self, dest: &Path) -> Result<(), String> {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
            remove_db_files(dest);
            let src = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let mut dst = Connection::open(dest).map_err(|err| err.to_string())?;
            {
                let backup =
                    rusqlite::backup::Backup::new(&src, &mut dst).map_err(|err| err.to_string())?;
                backup
                    .run_to_completion(128, Duration::ZERO, None)
                    .map_err(|err| err.to_string())?;
            }
            dst.execute_batch("PRAGMA journal_mode = DELETE;")
                .map_err(|err| err.to_string())?;
            Ok(())
        }
    }

    fn remove_db_files(path: &Path) {
        let _ = std::fs::remove_file(path);
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            let _ = std::fs::remove_file(path.with_file_name(format!("{name}-wal")));
            let _ = std::fs::remove_file(path.with_file_name(format!("{name}-shm")));
        }
    }
}

pub fn role_to_i64(role: crate::ride::std_provider::types::Role) -> i64 {
    use crate::ride::std_provider::types::Role;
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
    use crate::ride::std_provider::types::{ContentBlock, ToolResultBlock};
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

    pub fn validate_source_db(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err("conversation snapshot: file does not exist".into());
        }
        let path_str = path.to_string_lossy().replace('\\', "/");
        let conn =
            Self::open_raw(&path_str).map_err(|err| format!("conversation snapshot: {err}"))?;
        let (check_rows, _) = conn
            .execute("PRAGMA quick_check", &[])
            .map_err(|err| format!("conversation snapshot: {err}"))?;
        let ok = check_rows
            .first()
            .and_then(|r| r.first())
            .and_then(SqlVal::as_text)
            == Some("ok");
        if !ok {
            return Err("conversation snapshot: quick_check failed".into());
        }
        let (table_rows, _) = conn
            .execute(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('meta', 'records')",
                &[],
            )
            .map_err(|err| format!("conversation snapshot: {err}"))?;
        let count = table_rows
            .first()
            .and_then(|r| r.first())
            .and_then(SqlVal::as_i64)
            .unwrap_or(0);
        if count != 2 {
            return Err("conversation snapshot: missing meta or records tables".into());
        }
        conn.load_meta()
            .map_err(|err| format!("conversation snapshot: {err}"))?;
        Ok(conn)
    }

    pub fn read_state_only(path: &Path) -> Option<Status> {
        if !path.is_file() {
            return None;
        }
        let path_str = path.to_string_lossy().replace('\\', "/");
        let conn = Self::open_raw(&path_str).ok()?;
        let (rows, _) = conn
            .execute("SELECT value FROM meta WHERE key = 'state'", &[])
            .ok()?;
        let raw = rows.first()?.first()?.as_text()?;
        serde_json::from_str::<Option<Status>>(raw).ok().flatten()
    }

    fn init_schema(&self) -> Result<(), String> {
        self.execute_batch(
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
            CREATE VIRTUAL TABLE IF NOT EXISTS records_fts USING fts5(
                body,
                content='',
                contentless_delete=1,
                tokenize='trigram'
            );",
        )
    }

    pub fn load_meta(&self) -> Result<ConversationMeta, String> {
        let (rows, _) = self.execute("SELECT key, value FROM meta", &[])?;
        let mut meta = ConversationMeta::default();
        let mut has_row_count = false;
        for row in rows {
            let Some(key) = row.first().and_then(SqlVal::as_text) else {
                continue;
            };
            let Some(val) = row.get(1).and_then(SqlVal::as_text) else {
                continue;
            };
            match key {
                "epoch" => meta.epoch = val.to_string(),
                "seq" => meta.seq = val.parse().map_err(|e| format!("bad seq: {e}"))?,
                "row_count" => {
                    meta.row_count = val.parse().map_err(|e| format!("bad row_count: {e}"))?;
                    has_row_count = true;
                }
                "inbox" => meta.inbox = decode_json(val)?,
                "state" => meta.state = decode_json(val)?,
                "spent" => meta.spent = decode_json(val)?,
                "recovery_count" => {
                    meta.recovery_count = val
                        .parse()
                        .map_err(|e| format!("bad recovery_count: {e}"))?;
                }
                "recovery_window_at" => meta.recovery_window_at = decode_json(val)?,
                _ => {}
            }
        }
        if meta.epoch.is_empty() {
            meta.epoch = Uuid::new_v4().to_string();
        }
        if !has_row_count {
            let (cnt_rows, _) =
                self.execute("SELECT COALESCE(MAX(idx) + 1, 0) FROM records", &[])?;
            let derived = cnt_rows
                .first()
                .and_then(|r| r.first())
                .and_then(SqlVal::as_i64)
                .unwrap_or(0);
            meta.row_count = u64::try_from(derived).unwrap_or(0);
        }
        Ok(meta)
    }

    pub fn record_at(&self, idx: u64) -> Option<Record> {
        let idx_i = i64::try_from(idx).ok()?;
        let (rows, _) = self
            .execute(
                "SELECT payload FROM records WHERE idx = ?1",
                &[SqlVal::Int(idx_i)],
            )
            .ok()?;
        let raw = rows.first()?.first()?.as_text()?;
        serde_json::from_str(raw).ok()
    }

    pub fn place_of(&self, id: &str) -> Option<u64> {
        let (rows, _) = self
            .execute(
                "SELECT idx FROM records WHERE id = ?1",
                &[SqlVal::Text(id.to_string())],
            )
            .ok()?;
        let idx = rows.first()?.first()?.as_i64()?;
        u64::try_from(idx).ok()
    }

    pub fn owner_row(&self, idx: u64) -> Option<u64> {
        let idx_i = i64::try_from(idx).ok()?;
        let (rows, _) = self
            .execute(
                "SELECT MAX(idx) FROM records WHERE idx <= ?1 AND role != 2",
                &[SqlVal::Int(idx_i)],
            )
            .ok()?;
        let found = rows.first()?.first()?.as_i64()?;
        u64::try_from(found).ok()
    }

    pub fn results_of(&self, idx: u64) -> Vec<Record> {
        let Ok(idx_i) = i64::try_from(idx) else {
            return Vec::new();
        };
        let Ok((vis_rows, _)) = self.execute(
            "SELECT MIN(idx) FROM records WHERE idx > ?1 AND role != 2",
            &[SqlVal::Int(idx_i)],
        ) else {
            return Vec::new();
        };
        let next_vis = vis_rows
            .first()
            .and_then(|r| r.first())
            .and_then(SqlVal::as_i64);
        let (rows, _) = match next_vis {
            Some(bound) => self
                .execute(
                    "SELECT idx, payload FROM records WHERE idx > ?1 AND idx < ?2 AND role = 2 ORDER BY idx ASC",
                    &[SqlVal::Int(idx_i), SqlVal::Int(bound)],
                )
                .unwrap_or_default(),
            None => self
                .execute(
                    "SELECT idx, payload FROM records WHERE idx > ?1 AND role = 2 ORDER BY idx ASC",
                    &[SqlVal::Int(idx_i)],
                )
                .unwrap_or_default(),
        };
        let mut out = Vec::with_capacity(rows.len());
        for (expected, row) in (idx_i + 1..).zip(rows) {
            let Some(row_idx) = row.first().and_then(SqlVal::as_i64) else {
                break;
            };
            if row_idx != expected {
                break;
            }
            if let Some(raw) = row.get(1).and_then(SqlVal::as_text)
                && let Ok(rec) = serde_json::from_str(raw)
            {
                out.push(rec);
            }
        }
        out
    }

    pub fn last_created_at(&self) -> Option<String> {
        let (rows, _) = self
            .execute(
                "SELECT created_at FROM records ORDER BY idx DESC LIMIT 1",
                &[],
            )
            .ok()?;
        rows.first()?.first()?.as_text().map(str::to_string)
    }

    pub fn trailing_rows(&self, limit: u64, before_idx: Option<u64>) -> Vec<(u64, Record)> {
        let (rows, _) = match before_idx {
            Some(bound) => {
                let Ok(b) = i64::try_from(bound) else {
                    return Vec::new();
                };
                self.execute(
                    "SELECT idx, payload FROM records WHERE idx < ?1 ORDER BY idx DESC LIMIT ?2",
                    &[SqlVal::Int(b), SqlVal::Int(limit as i64)],
                )
                .unwrap_or_default()
            }
            None => self
                .execute(
                    "SELECT idx, payload FROM records ORDER BY idx DESC LIMIT ?1",
                    &[SqlVal::Int(limit as i64)],
                )
                .unwrap_or_default(),
        };
        rows.into_iter()
            .filter_map(|row| {
                let idx = u64::try_from(row.first()?.as_i64()?).ok()?;
                let rec: Record = serde_json::from_str(row.get(1)?.as_text()?).ok()?;
                Some((idx, rec))
            })
            .collect()
    }

    pub fn records_range_asc(
        &self,
        start_incl: u64,
        end_excl: Option<u64>,
    ) -> Vec<(usize, Record)> {
        let Ok(s) = i64::try_from(start_incl) else {
            return Vec::new();
        };
        let (rows, _) = match end_excl {
            Some(e) => {
                let Ok(e_i) = i64::try_from(e) else {
                    return Vec::new();
                };
                self.execute(
                    "SELECT idx, payload FROM records WHERE idx >= ?1 AND idx < ?2 ORDER BY idx ASC",
                    &[SqlVal::Int(s), SqlVal::Int(e_i)],
                )
                .unwrap_or_default()
            }
            None => self
                .execute(
                    "SELECT idx, payload FROM records WHERE idx >= ?1 ORDER BY idx ASC",
                    &[SqlVal::Int(s)],
                )
                .unwrap_or_default(),
        };
        rows.into_iter()
            .filter_map(|row| {
                let idx = usize::try_from(row.first()?.as_i64()?).ok()?;
                let rec: Record = serde_json::from_str(row.get(1)?.as_text()?).ok()?;
                Some((idx, rec))
            })
            .collect()
    }

    pub fn context_records(&self) -> Vec<Record> {
        let Ok((comp_rows, _)) = self.execute(
            "SELECT idx, kept_from_id FROM records WHERE is_compaction = 1 AND state = 0 ORDER BY idx DESC LIMIT 1",
            &[],
        ) else {
            return Vec::new();
        };
        let Some(comp_row) = comp_rows.first() else {
            return self
                .records_range_asc(0, None)
                .into_iter()
                .map(|(_, r)| r)
                .collect();
        };
        let Some(summary_idx) = comp_row.first().and_then(SqlVal::as_i64) else {
            return Vec::new();
        };
        let summary_u64 = u64::try_from(summary_idx).unwrap_or(0);
        let kept_idx = comp_row
            .get(1)
            .and_then(SqlVal::as_text)
            .and_then(|id| self.place_of(id))
            .filter(|&k| k < summary_u64);

        let mut out = Vec::new();
        if let Some(summary) = self.record_at(summary_u64) {
            out.push(summary);
        }
        if let Some(kept) = kept_idx {
            let (kept_rows, _) = self
                .execute(
                    "SELECT payload FROM records WHERE idx >= ?1 AND idx < ?2 AND is_compaction = 0 ORDER BY idx ASC",
                    &[SqlVal::Int(kept as i64), SqlVal::Int(summary_idx)],
                )
                .unwrap_or_default();
            for row in kept_rows {
                if let Some(raw) = row.first().and_then(SqlVal::as_text)
                    && let Ok(rec) = serde_json::from_str(raw)
                {
                    out.push(rec);
                }
            }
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
                self.execute(
                    "SELECT MIN(idx) FROM records WHERE idx >= ?1 AND role != 2",
                    &[SqlVal::Int(end_i)],
                )
                .ok()
            })
            .and_then(|(rows, _)| rows.first()?.first()?.as_i64())
            .and_then(|idx| u64::try_from(idx).ok());
        self.records_range_asc(aligned_start, next_vis)
    }

    pub fn records_since_seq(&self, since_seq: u64) -> Vec<(usize, Record)> {
        let Ok(seq_i) = i64::try_from(since_seq) else {
            return Vec::new();
        };
        let (rows, _) = self
            .execute(
                "SELECT idx, payload FROM records WHERE seq > ?1 ORDER BY idx ASC",
                &[SqlVal::Int(seq_i)],
            )
            .unwrap_or_default();
        rows.into_iter()
            .filter_map(|row| {
                let idx = usize::try_from(row.first()?.as_i64()?).ok()?;
                let rec: Record = serde_json::from_str(row.get(1)?.as_text()?).ok()?;
                Some((idx, rec))
            })
            .collect()
    }

    pub fn search(&self, query: &str, limit: u32) -> Vec<Record> {
        let trimmed = query.trim();
        let cap = limit as usize;
        if trimmed.is_empty() || cap == 0 {
            return Vec::new();
        }
        if trimmed.chars().count() >= 3 {
            let escaped = format!("\"{}\"", trimmed.replace('"', "\"\""));
            let Ok((rows, _)) = self.execute(
                "SELECT r.payload FROM records_fts f
                 JOIN records r ON r.idx = f.rowid
                 WHERE records_fts MATCH ?1
                 ORDER BY r.idx DESC
                 LIMIT ?2",
                &[SqlVal::Text(escaped), SqlVal::Int(i64::from(limit))],
            ) else {
                return Vec::new();
            };
            return rows
                .into_iter()
                .filter_map(|row| serde_json::from_str(row.first()?.as_text()?).ok())
                .collect();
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
        let (rows, _) = self.execute(
            "SELECT value_json FROM extensions WHERE namespace = ?1",
            &[SqlVal::Text(namespace.to_string())],
        )?;
        Ok(rows
            .first()
            .and_then(|r| r.first())
            .and_then(SqlVal::as_text)
            .map(str::to_string))
    }

    pub fn set_ext(&self, namespace: &str, value_json: Option<&str>) -> Result<(), String> {
        match value_json {
            None => {
                self.execute(
                    "DELETE FROM extensions WHERE namespace = ?1",
                    &[SqlVal::Text(namespace.to_string())],
                )?;
            }
            Some(json) => {
                self.execute(
                    "INSERT OR REPLACE INTO extensions(namespace, value_json) VALUES(?1, ?2)",
                    &[
                        SqlVal::Text(namespace.to_string()),
                        SqlVal::Text(json.to_string()),
                    ],
                )?;
            }
        }
        Ok(())
    }

    pub fn flush_batch(
        &self,
        meta: Option<&ConversationMeta>,
        dirty: &BTreeMap<u64, (u64, Record)>,
        truncate_from: Option<u64>,
        replace_all: bool,
    ) -> Result<(), String> {
        if meta.is_none() && dirty.is_empty() && truncate_from.is_none() && !replace_all {
            return Ok(());
        }
        let mut stmts: Vec<(String, Vec<SqlVal>)> = Vec::new();
        if replace_all {
            stmts.push(("DELETE FROM records".into(), Vec::new()));
            stmts.push(("DELETE FROM records_fts".into(), Vec::new()));
        } else if let Some(from) = truncate_from {
            let from_i = i64::try_from(from).unwrap_or(i64::MAX);
            stmts.push((
                "DELETE FROM records WHERE idx >= ?1".into(),
                vec![SqlVal::Int(from_i)],
            ));
            stmts.push((
                "DELETE FROM records_fts WHERE rowid >= ?1".into(),
                vec![SqlVal::Int(from_i)],
            ));
        }

        for (&idx, &(seq, ref rec)) in dirty {
            let idx_i = i64::try_from(idx).map_err(|_| "row index overflow".to_string())?;
            let seq_i = i64::try_from(seq).unwrap_or(i64::MAX);
            let is_compaction = i64::from(rec.is_compaction());
            let kept_from = rec.kept_from().map_or(SqlVal::Null, SqlVal::Text);
            let payload = encode_json(rec)?;
            stmts.push((
                "INSERT OR REPLACE INTO records(idx, id, seq, role, state, is_compaction, kept_from_id, created_at, payload)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)".into(),
                vec![
                    SqlVal::Int(idx_i),
                    SqlVal::Text(rec.id.clone()),
                    SqlVal::Int(seq_i),
                    SqlVal::Int(role_to_i64(rec.prompt.role)),
                    SqlVal::Int(state_to_i64(rec.state)),
                    SqlVal::Int(is_compaction),
                    kept_from,
                    SqlVal::Text(rec.created_at.clone()),
                    SqlVal::Text(payload),
                ],
            ));
            if rec.state != State::Writing {
                stmts.push((
                    "DELETE FROM records_fts WHERE rowid = ?1".into(),
                    vec![SqlVal::Int(idx_i)],
                ));
                let body = extract_searchable_text(rec);
                if !body.is_empty() {
                    stmts.push((
                        "INSERT INTO records_fts(rowid, body) VALUES(?1, ?2)".into(),
                        vec![SqlVal::Int(idx_i), SqlVal::Text(body)],
                    ));
                }
            }
        }

        if let Some(m) = meta {
            let pairs = [
                ("epoch", m.epoch.clone()),
                ("seq", m.seq.to_string()),
                ("row_count", m.row_count.to_string()),
                ("inbox", encode_json(&m.inbox)?),
                ("state", encode_json(&m.state)?),
                ("spent", encode_json(&m.spent)?),
                ("recovery_count", m.recovery_count.to_string()),
                ("recovery_window_at", encode_json(&m.recovery_window_at)?),
            ];
            for (k, v) in pairs {
                stmts.push((
                    "INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)".into(),
                    vec![SqlVal::Text(k.into()), SqlVal::Text(v)],
                ));
            }
        }

        self.transaction(stmts)
    }
}
