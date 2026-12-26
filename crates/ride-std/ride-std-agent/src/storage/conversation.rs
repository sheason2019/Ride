//! Central conversation state backed by SQLite (`DbConn`) with a dirty write
//! buffer for hot streaming deltas, indexed context slicing, and search.

use super::db::{ConversationMeta, DbConn};
use super::recovery::{RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS};
use super::types::{AgentEvent, ContextMessage, Record, State, is_streaming_event};
use super::wire::{PatchData, SnapshotData};
use crate::contract::{ContentBlock, Role, Usage};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

const BROADCAST_CAP: usize = 512;

pub struct ConversationStore {
    pub(crate) conn: DbConn,
    pub meta: ConversationMeta,
    pub(crate) dirty_meta: bool,
    pub(crate) dirty_records: BTreeMap<u64, (u64, Record)>,
}

impl ConversationStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = DbConn::open(path)?;
        let meta = conn.load_meta()?;
        Ok(Self {
            conn,
            meta,
            dirty_meta: false,
            dirty_records: BTreeMap::new(),
        })
    }

    #[cfg(test)]
    pub fn new_in_memory() -> Result<Self, String> {
        let conn = DbConn::open_in_memory()?;
        let meta = ConversationMeta::new();
        Ok(Self {
            conn,
            meta,
            dirty_meta: true,
            dirty_records: BTreeMap::new(),
        })
    }

    pub fn flush_dirty(&mut self) -> Result<(), String> {
        self.conn
            .flush_batch(self.dirty_meta.then_some(&self.meta), &self.dirty_records)?;
        self.dirty_meta = false;
        self.dirty_records.clear();
        Ok(())
    }

    pub fn close(&mut self) {
        self.dirty_meta = false;
        self.dirty_records.clear();
        self.conn.close();
    }

    pub fn ensure_invariants(&mut self) {
        if self.meta.epoch.is_empty() {
            self.meta.epoch = Uuid::new_v4().to_string();
            self.dirty_meta = true;
        }
    }

    pub fn row_count(&self) -> usize {
        usize::try_from(self.meta.row_count).unwrap_or(0)
    }

    pub fn record_at(&self, at: usize) -> Option<Record> {
        let idx = u64::try_from(at).ok()?;
        if idx >= self.meta.row_count {
            return None;
        }
        if let Some((_, rec)) = self.dirty_records.get(&idx) {
            return Some(rec.clone());
        }
        self.conn.record_at(idx)
    }

    pub fn place_of(&self, id: &str) -> Option<usize> {
        if let Some((&idx, _)) = self
            .dirty_records
            .iter()
            .rev()
            .find(|(_, (_, r))| r.id == id)
        {
            return usize::try_from(idx).ok();
        }
        self.conn
            .place_of(id)
            .filter(|&idx| !self.dirty_records.contains_key(&idx))
            .and_then(|idx| usize::try_from(idx).ok())
    }

    pub fn record_by_id(&self, id: &str) -> Option<Record> {
        self.place_of(id).and_then(|at| self.record_at(at))
    }

    pub fn last_id(&self) -> Option<String> {
        let last = self.meta.row_count.checked_sub(1)?;
        self.record_at(last as usize).map(|r| r.id)
    }

    pub fn last_created_at(&self) -> Option<String> {
        if self.meta.row_count == 0 {
            return None;
        }
        if let Some((_, (_, rec))) = self.dirty_records.last_key_value() {
            return Some(rec.created_at.clone());
        }
        self.conn.last_created_at()
    }

    pub fn last_assistant_usage(&mut self) -> Option<crate::contract::Usage> {
        let extract = |r: &Record| {
            if r.prompt.role != Role::Assistant || r.is_compaction() || r.is_notice() {
                return None;
            }
            if r.input_tokens.is_none()
                && r.output_tokens.is_none()
                && r.cache_read_tokens.is_none()
                && r.cache_write_tokens.is_none()
            {
                return None;
            }
            Some(crate::contract::Usage {
                input_tokens: r.input_tokens,
                output_tokens: r.output_tokens,
                cache_read_tokens: r.cache_read_tokens,
                cache_write_tokens: r.cache_write_tokens,
            })
        };
        let mut dirty_iter = self
            .dirty_records
            .iter()
            .rev()
            .map(|(&idx, (_, rec))| (idx, rec))
            .peekable();
        let mut cursor = None;
        loop {
            let chunk = self.conn.trailing_rows(32, cursor);
            let mut db_idx = 0usize;
            while db_idx < chunk.len() || (chunk.is_empty() && dirty_iter.peek().is_some()) {
                let take_dirty = match (dirty_iter.peek(), chunk.get(db_idx)) {
                    (Some((d_idx, _)), Some((c_idx, _))) => *d_idx >= *c_idx,
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (None, None) => break,
                };
                if take_dirty {
                    let (d_idx, rec) = dirty_iter.next().expect("peeked dirty");
                    if let Some((c_idx, _)) = chunk.get(db_idx)
                        && *c_idx == d_idx
                    {
                        cursor = Some(*c_idx);
                        db_idx += 1;
                    }
                    if rec.is_compaction() {
                        return None;
                    }
                    if let Some(usage) = extract(rec) {
                        return Some(usage);
                    }
                } else {
                    let (c_idx, rec) = &chunk[db_idx];
                    cursor = Some(*c_idx);
                    db_idx += 1;
                    if rec.is_compaction() {
                        return None;
                    }
                    if let Some(usage) = extract(rec) {
                        return Some(usage);
                    }
                }
            }
            if chunk.is_empty() {
                return None;
            }
        }
    }

    pub fn context_slice(&mut self) -> Vec<Record> {
        let _ = self.flush_dirty();
        self.conn.context_records()
    }

    pub fn context_messages(&mut self) -> Vec<ContextMessage> {
        self.context_slice()
            .into_iter()
            .filter(|r| {
                if r.is_compaction() {
                    r.state == State::Done
                } else if r.is_notice() {
                    false
                } else {
                    !r.prompt.content.is_empty()
                }
            })
            .map(|r| ContextMessage {
                id: r.id,
                prompt: r.prompt,
            })
            .collect()
    }

    pub fn last_answer(&mut self) -> Option<String> {
        let _ = self.flush_dirty();
        let mut cursor = None;
        loop {
            let chunk = self.conn.trailing_rows(32, cursor);
            if chunk.is_empty() {
                return None;
            }
            for (idx, rec) in chunk {
                cursor = Some(idx);
                if rec.is_compaction() {
                    return None;
                }
                if rec.is_notice() {
                    continue;
                }
                match rec.prompt.role {
                    Role::Assistant => {
                        if rec.state != State::Done {
                            return None;
                        }
                        let text = rec
                            .prompt
                            .content
                            .iter()
                            .filter_map(|block| match block {
                                ContentBlock::Text(text) => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        return (!text.trim().is_empty()).then_some(text);
                    }
                    Role::User => return None,
                    _ => {}
                }
            }
        }
    }

    pub fn reset_recovery(&mut self) {
        if self.meta.recovery_count != 0 || self.meta.recovery_window_at.is_some() {
            self.meta.recovery_count = 0;
            self.meta.recovery_window_at = None;
            self.meta.seq += 1;
            self.dirty_meta = true;
        }
    }

    pub fn page(&mut self, before: Option<&str>, limit: u32) -> Result<Vec<Record>, String> {
        self.flush_dirty()?;
        self.conn.page_before(before, limit, self.meta.row_count)
    }

    pub fn search(&mut self, query: &str, limit: u32) -> Vec<Record> {
        if let Err(err) = self.flush_dirty() {
            eprintln!("warning: flush_dirty failed in search: {err}");
        }
        self.conn.search(query, limit)
    }

    pub(crate) fn add_spent(&mut self, usage: Usage) {
        let add = |slot: &mut Option<u64>, val: Option<u32>| {
            if let Some(n) = val {
                *slot = Some(slot.unwrap_or(0) + u64::from(n));
            }
        };
        add(&mut self.meta.spent.input_tokens, usage.input_tokens);
        add(&mut self.meta.spent.output_tokens, usage.output_tokens);
        add(
            &mut self.meta.spent.cache_read_tokens,
            usage.cache_read_tokens,
        );
        add(
            &mut self.meta.spent.cache_write_tokens,
            usage.cache_write_tokens,
        );
        self.dirty_meta = true;
    }

    pub fn record_recovery_attempt(&mut self, now_secs: i64) -> bool {
        if self
            .meta
            .recovery_window_at
            .is_none_or(|at| now_secs - at > RECOVERY_WINDOW_SECS)
        {
            self.meta.recovery_window_at = Some(now_secs);
            self.meta.recovery_count = 1;
            self.meta.seq += 1;
            self.dirty_meta = true;
            return true;
        }
        if self.meta.recovery_count >= RECOVERY_MAX_ATTEMPTS {
            return false;
        }
        self.meta.recovery_count += 1;
        self.meta.seq += 1;
        self.dirty_meta = true;
        true
    }

    pub fn get_ext(&self, namespace: &str) -> Result<Option<String>, String> {
        self.conn.get_ext(namespace)
    }

    pub fn set_ext(&self, namespace: &str, value_json: Option<&str>) -> Result<(), String> {
        self.conn.set_ext(namespace, value_json)
    }

    pub fn snapshot_window(&mut self, window: usize) -> SnapshotData {
        self.ensure_invariants();
        if let Err(err) = self.flush_dirty() {
            eprintln!("warning: flush_dirty failed in snapshot_window: {err}");
        }
        let records = if self.meta.row_count == 0 || window == 0 {
            Vec::new()
        } else {
            let raw_start = self.meta.row_count.saturating_sub(window as u64);
            let start = self
                .conn
                .owner_row(raw_start)
                .unwrap_or(raw_start)
                .min(raw_start);
            self.conn.records_range_asc(start, None)
        };
        SnapshotData {
            epoch: self.meta.epoch.clone(),
            seq: self.meta.seq,
            row_count: self.meta.row_count,
            records,
            inbox: self.meta.inbox.clone(),
            state: self.meta.state.clone(),
            spent: self.meta.spent,
        }
    }

    pub fn fetch_page(&mut self, start: u64, limit: usize) -> (String, Vec<(usize, Record)>) {
        self.ensure_invariants();
        if let Err(err) = self.flush_dirty() {
            eprintln!("warning: flush_dirty failed in fetch_page: {err}");
        }
        (self.meta.epoch.clone(), self.conn.fetch_page(start, limit))
    }

    pub fn patch_since(&mut self, epoch: &str, since_seq: u64) -> Option<Option<PatchData>> {
        if self.meta.epoch.is_empty() || epoch != self.meta.epoch || since_seq > self.meta.seq {
            return None;
        }
        if since_seq == self.meta.seq {
            return Some(None);
        }
        if let Err(err) = self.flush_dirty() {
            eprintln!("warning: flush_dirty failed in patch_since (forcing resync): {err}");
            return None;
        }
        let records = self.conn.records_since_seq(since_seq);
        Some(Some(PatchData {
            epoch: self.meta.epoch.clone(),
            seq: self.meta.seq,
            len: self.row_count(),
            records,
            inbox: self.meta.inbox.clone(),
            state: self.meta.state.clone(),
        }))
    }
}

pub fn is_visible_row(record: &Record) -> bool {
    record.prompt.role != Role::ToolResult
}

pub(crate) type LiveItem = (String, u64, u64, AgentEvent);

#[derive(Clone)]
pub struct Conversation {
    store: Arc<Mutex<ConversationStore>>,
    events: broadcast::Sender<LiveItem>,
}

impl Conversation {
    pub fn open(path: &Path) -> Result<Self, String> {
        let store = ConversationStore::open(path)?;
        let (events, _) = broadcast::channel(BROADCAST_CAP);
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            events,
        })
    }

    #[cfg(test)]
    pub fn new_empty() -> Self {
        let store = ConversationStore::new_in_memory().expect("in-memory sqlite conversation");
        let (events, _) = broadcast::channel(BROADCAST_CAP);
        Self {
            store: Arc::new(Mutex::new(store)),
            events,
        }
    }

    pub fn store_arc(&self) -> Arc<Mutex<ConversationStore>> {
        Arc::clone(&self.store)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveItem> {
        self.events.subscribe()
    }

    pub fn read<T>(&self, f: impl FnOnce(&mut ConversationStore) -> T) -> T {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    pub fn mutate<T>(&self, f: impl FnOnce(&mut ConversationStore) -> T) -> T {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    pub fn project(&self, event: AgentEvent) -> Option<(u64, bool)> {
        let streaming = is_streaming_event(&event);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let prev_seq = guard.meta.seq;
        if !guard.apply_event(&event) {
            return None;
        }
        let epoch = guard.meta.epoch.clone();
        let seq = guard.meta.seq;
        let _ = self.events.send((epoch, prev_seq, seq, event));
        Some((seq, streaming))
    }
}
