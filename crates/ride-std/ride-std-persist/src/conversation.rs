//! Single-writer conversation state backed by SQLite (`DbConn`) with a
//! dirty write buffer for hot streaming deltas, indexed context slicing,
//! and incremental patch / sparse page application.

use crate::channels::{AgentEvent, ContextMessage};
use crate::db::{ConversationMeta, DbConn};
use crate::recovery::{RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS};
use crate::ride::std_provider::types::{ContentBlock, Role, Usage};
use crate::types::{MAX_NAMED_ROWS, Record, RowMove, State, status_name};
use crate::wire::{PatchData, SnapshotData};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

const BROADCAST_CAP: usize = 512;

/// Mutable conversation store pairing an open `DbConn` with an in-memory dirty
/// buffer so streaming deltas stay zero-write-amplification until flushed.
pub struct ConversationStore {
    pub(crate) conn: DbConn,
    pub meta: ConversationMeta,
    pub(crate) dirty_meta: bool,
    pub(crate) dirty_records: BTreeMap<u64, (u64, Record)>,
    dirty_truncate: Option<u64>,
    pub(crate) pending_replace_all: bool,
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
            dirty_truncate: None,
            pending_replace_all: false,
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
            dirty_truncate: None,
            pending_replace_all: false,
        })
    }

    pub fn flush_dirty(&mut self) -> Result<(), String> {
        self.conn.flush_batch(
            self.dirty_meta.then_some(&self.meta),
            &self.dirty_records,
            self.dirty_truncate,
            self.pending_replace_all,
        )?;
        self.dirty_meta = false;
        self.dirty_records.clear();
        self.dirty_truncate = None;
        self.pending_replace_all = false;
        Ok(())
    }

    pub fn backup_to(&mut self, dest: &Path) -> Result<(), String> {
        self.flush_dirty()?;
        self.conn.backup_to(dest)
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

    pub(crate) fn visible_in_db(&self, idx: u64) -> bool {
        !self.pending_replace_all && self.dirty_truncate.is_none_or(|t| idx < t)
    }

    pub fn record_at(&self, at: usize) -> Option<Record> {
        let idx = u64::try_from(at).ok()?;
        if idx >= self.meta.row_count {
            return None;
        }
        if let Some((_, rec)) = self.dirty_records.get(&idx) {
            return Some(rec.clone());
        }
        self.visible_in_db(idx)
            .then(|| self.conn.record_at(idx))
            .flatten()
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
        if self.pending_replace_all {
            return None;
        }
        self.conn
            .place_of(id)
            .filter(|&idx| {
                self.dirty_truncate.is_none_or(|t| idx < t)
                    && !self.dirty_records.contains_key(&idx)
            })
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

    pub fn owner_row(&self, at: usize) -> usize {
        let Ok(at_u64) = u64::try_from(at) else {
            return at;
        };
        if self.record_at(at).is_some_and(|r| is_visible_row(&r)) {
            return at;
        }
        let dirty_vis = self
            .dirty_records
            .range(..=at_u64)
            .rev()
            .find(|(_, (_, r))| is_visible_row(r))
            .map(|(&idx, _)| idx);
        let db_vis = if !self.pending_replace_all {
            let cap = self
                .dirty_truncate
                .map_or(at_u64, |t| at_u64.min(t.saturating_sub(1)));
            self.conn
                .owner_row(cap)
                .filter(|idx| !self.dirty_records.contains_key(idx))
        } else {
            None
        };
        dirty_vis
            .into_iter()
            .chain(db_vis)
            .max()
            .and_then(|idx| usize::try_from(idx).ok())
            .unwrap_or(at)
    }

    pub fn results_of(&self, at: usize) -> Vec<Record> {
        if !self.record_at(at).is_some_and(|r| is_visible_row(&r)) {
            return Vec::new();
        }
        let at_u64 = at as u64;
        if self.dirty_records.is_empty() && self.visible_in_db(at_u64 + 1) {
            return self.conn.results_of(at_u64);
        }
        let mut out = Vec::new();
        for idx in (at + 1)..self.row_count() {
            let Some(rec) = self.record_at(idx) else {
                break;
            };
            if is_visible_row(&rec) {
                break;
            }
            out.push(rec);
        }
        out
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
        let _ = self.flush_dirty();
        self.conn.search(query, limit)
    }

    pub fn live_stamp(&self) -> String {
        use std::fmt::Write as _;
        let mut stamp = String::new();
        let _ = write!(
            stamp,
            "{}|{}|{}",
            self.meta.inbox.len(),
            self.meta.row_count,
            self.meta.state.as_ref().map_or("", status_name)
        );
        stamp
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
        let _ = self.flush_dirty();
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
        let _ = self.flush_dirty();
        (self.meta.epoch.clone(), self.conn.fetch_page(start, limit))
    }

    /// Computes an incremental patch from `(epoch, since_seq)`:
    /// - `None`: epoch mismatch or client ahead — caller must send `Snapshot`.
    /// - `Some(None)`: already at `self.meta.seq` — nothing to send.
    /// - `Some(Some(patch))`: changed records + current inbox & status.
    pub fn patch_since(&mut self, epoch: &str, since_seq: u64) -> Option<Option<PatchData>> {
        if self.meta.epoch.is_empty() || epoch != self.meta.epoch || since_seq > self.meta.seq {
            return None;
        }
        if since_seq == self.meta.seq {
            return Some(None);
        }
        let _ = self.flush_dirty();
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

    pub fn replace_snapshot(&mut self, data: SnapshotData) -> RowMove {
        self.meta.epoch = if data.epoch.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            data.epoch
        };
        self.meta.seq = data.seq;
        self.meta.row_count = data.row_count;
        self.meta.inbox = data.inbox;
        self.meta.state = data.state;
        self.meta.spent = data.spent;
        self.dirty_meta = true;
        self.dirty_records.clear();
        self.dirty_truncate = None;
        self.pending_replace_all = true;
        for (idx, rec) in data.records {
            self.dirty_records.insert(idx as u64, (self.meta.seq, rec));
        }
        RowMove::Whole
    }

    pub fn apply_patch(&mut self, patch: PatchData) -> RowMove {
        self.ensure_invariants();
        let was_empty = self.meta.seq == 0 && self.meta.row_count == 0;
        let prev_len = self.row_count();
        self.meta.epoch = patch.epoch;
        self.meta.seq = patch.seq;
        self.meta.row_count = patch.len as u64;
        self.meta.inbox = patch.inbox;
        self.meta.state = patch.state;
        self.dirty_meta = true;

        if patch.len < prev_len {
            let cut = patch.len as u64;
            self.dirty_truncate = Some(self.dirty_truncate.map_or(cut, |held| held.min(cut)));
            self.dirty_records.retain(|&idx, _| idx < cut);
        }

        let mut changed = BTreeSet::new();
        for (at, record) in patch.records {
            if at < patch.len {
                self.dirty_records
                    .insert(at as u64, (self.meta.seq, record));
                if !was_empty {
                    changed.insert(self.owner_row(at));
                    changed.insert(at);
                }
            }
        }
        if was_empty || changed.len() > MAX_NAMED_ROWS {
            RowMove::Whole
        } else {
            RowMove::Rows {
                listing: (self.row_count() != prev_len).then_some(self.row_count()),
                changed: changed.into_iter().collect(),
            }
        }
    }

    pub fn apply_page(&mut self, epoch: &str, records: Vec<(usize, Record)>) -> Option<RowMove> {
        if self.meta.epoch.is_empty() || epoch != self.meta.epoch || records.is_empty() {
            return None;
        }
        let mut changed = BTreeSet::new();
        let row_count = self.row_count();
        for (at, record) in records {
            if at >= row_count {
                continue;
            }
            self.dirty_records
                .insert(at as u64, (self.meta.seq, record));
            changed.insert(self.owner_row(at));
            changed.insert(at);
        }
        if changed.is_empty() {
            return None;
        }
        if changed.len() > MAX_NAMED_ROWS {
            Some(RowMove::Whole)
        } else {
            Some(RowMove::Rows {
                listing: None,
                changed: changed.into_iter().collect(),
            })
        }
    }

    #[cfg(test)]
    pub fn all_records(&mut self) -> Vec<Record> {
        let _ = self.flush_dirty();
        self.conn
            .records_range_asc(0, None)
            .into_iter()
            .map(|(_, r)| r)
            .collect()
    }
}

pub fn is_visible_row(record: &Record) -> bool {
    record.prompt.role != Role::ToolResult
}

/// Thread-safe handle to one open SQLite-backed conversation plus its live event stream.
#[derive(Clone)]
pub struct Conversation {
    store: Arc<Mutex<ConversationStore>>,
    events: broadcast::Sender<(u64, AgentEvent)>,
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

    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.store) as usize as u64
    }

    pub fn store_arc(&self) -> Arc<Mutex<ConversationStore>> {
        Arc::clone(&self.store)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(u64, AgentEvent)> {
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

    pub fn backup_to(&self, dest: &Path) -> Result<(), String> {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.backup_to(dest)
    }

    /// Daemon-side projection: mutates state, and
    /// broadcasts `(seq, event)` under the lock so subscribers preserve order.
    pub fn project(&self, event: AgentEvent) -> Option<(u64, RowMove, bool)> {
        let streaming = crate::channels::is_streaming(&event);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let mv = guard.apply_event(&event, None)?;
        let seq = guard.meta.seq;
        let _ = self.events.send((seq, event));
        Some((seq, mv, streaming))
    }

    pub fn apply_remote_event(&self, seq: u64, event: &AgentEvent) -> Option<(RowMove, bool)> {
        let streaming = crate::channels::is_streaming(event);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let mv = guard.apply_event(event, Some(seq))?;
        Some((mv, streaming))
    }

    pub fn apply_snapshot(&self, snapshot: SnapshotData) -> RowMove {
        self.mutate(|store| store.replace_snapshot(snapshot))
    }

    pub fn apply_patch(&self, patch: PatchData) -> RowMove {
        self.mutate(|store| store.apply_patch(patch))
    }

    pub fn apply_page(&self, epoch: &str, records: Vec<(usize, Record)>) -> Option<RowMove> {
        self.mutate(|store| store.apply_page(epoch, records))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_agent::events::{
        AssistantFinishedEvent, AssistantStartedEvent, CompactedEvent, DraftDeltaEvent,
        InboxQueuedEvent, InboxRemovedEvent, StatusChangedEvent, ToolFinishedEvent,
        ToolOutputEvent, ToolStartedEvent, UserPromptEvent,
    };
    use crate::ride::std_provider::types::{
        Prompt as CorePrompt, PromptDelta, Thinking, ToolCall, ToolResultBlock,
    };
    use crate::types::{InboxEntry, Status};
    use crate::wire::SNAPSHOT_WINDOW;

    #[test]
    fn user_and_assistant_domain_events_converge_across_stream() {
        let server = Conversation::new_empty();
        let client = Conversation::new_empty();
        let snap = server.read(|d| d.snapshot_window(SNAPSHOT_WINDOW));
        assert_eq!(client.apply_snapshot(snap), RowMove::Whole);
        let mut rx = server.subscribe();

        let mv_u = server.project(AgentEvent::UserPrompt(UserPromptEvent {
            agent_id: "a".into(),
            id: "u1".into(),
            prompt: CorePrompt {
                role: Role::User,
                content: vec![ContentBlock::Text("hi".into())],
                extra_json: None,
            },
            created_at: "2026-01-01T00:00:00Z".into(),
            inbox_id: None,
        }));
        assert!(matches!(
            mv_u,
            Some((
                1,
                RowMove::Rows {
                    listing: Some(1),
                    ..
                },
                false
            ))
        ));

        let mv_a = server.project(AgentEvent::AssistantStarted(AssistantStartedEvent {
            agent_id: "a".into(),
            id: "a1".into(),
            created_at: "2026-01-01T00:00:01Z".into(),
        }));
        assert!(matches!(
            mv_a,
            Some((
                2,
                RowMove::Rows {
                    listing: Some(2),
                    ..
                },
                false
            ))
        ));

        let thought = Thinking {
            text: "let me ".into(),
            signature: Some("sig".into()),
        };
        server.project(AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a".into(),
            delta: PromptDelta::Thinking(thought.clone()),
        }));
        server.project(AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a".into(),
            delta: PromptDelta::Text("hello".into()),
        }));
        let call = ToolCall {
            id: "c1".into(),
            name: "ls".into(),
            input_json: "{}".into(),
            display: None,
        };
        server.project(AgentEvent::AssistantFinished(AssistantFinishedEvent {
            agent_id: "a".into(),
            id: "a1".into(),
            content: vec![
                ContentBlock::Thinking(thought),
                ContentBlock::Text("hello".into()),
                ContentBlock::ToolCall(call),
            ],
            usage: Some(Usage {
                input_tokens: None,
                output_tokens: Some(42),
                cache_read_tokens: None,
                cache_write_tokens: None,
            }),
            thinking_started_at: None,
            thinking_ended_at: None,
        }));

        while let Ok((seq, ev)) = rx.try_recv() {
            client.apply_remote_event(seq, &ev);
        }

        server.read(|s| {
            client.read(|c| {
                assert_eq!(s.meta.seq, c.meta.seq);
                assert_eq!(s.all_records(), c.all_records());
                assert_eq!(s.meta.spent, c.meta.spent);
                assert_eq!(c.record_at(1).unwrap().parent_id.as_deref(), Some("u1"));
                assert_eq!(c.meta.spent.output_tokens, Some(42));
            });
        });
    }

    #[test]
    fn concurrent_tool_outputs_and_row_move_ownership() {
        let conv = Conversation::new_empty();
        conv.project(AgentEvent::AssistantStarted(AssistantStartedEvent {
            agent_id: "a".into(),
            id: "call".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
        }));
        let (_, mv1, _) = conv
            .project(AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: "a".into(),
                id: "r1".into(),
                call_id: "c1".into(),
                name: "sh".into(),
                created_at: "2026-01-01T00:00:01Z".into(),
            }))
            .unwrap();
        assert_eq!(
            mv1,
            RowMove::Rows {
                listing: Some(2),
                changed: vec![0, 1]
            }
        );
        conv.project(AgentEvent::ToolStarted(ToolStartedEvent {
            agent_id: "a".into(),
            id: "r2".into(),
            call_id: "c2".into(),
            name: "sh".into(),
            created_at: "2026-01-01T00:00:02Z".into(),
        }));

        let (_, out1, _) = conv
            .project(AgentEvent::ToolOutput(ToolOutputEvent {
                agent_id: "a".into(),
                call_id: "c1".into(),
                chunk: "out1".into(),
            }))
            .unwrap();
        assert_eq!(
            out1,
            RowMove::Rows {
                listing: None,
                changed: vec![0]
            }
        );
        conv.project(AgentEvent::ToolOutput(ToolOutputEvent {
            agent_id: "a".into(),
            call_id: "c2".into(),
            chunk: "out2".into(),
        }));

        conv.read(|d| {
            let results = d.results_of(0);
            assert_eq!(results.len(), 2);
            let ContentBlock::ToolResult(r1) = &results[0].content()[0] else {
                panic!("expected tool result");
            };
            assert_eq!(r1.content, vec![ToolResultBlock::Text("out1".into())]);
            let ContentBlock::ToolResult(r2) = &results[1].content()[0] else {
                panic!("expected tool result");
            };
            assert_eq!(r2.content, vec![ToolResultBlock::Text("out2".into())]);
        });

        conv.project(AgentEvent::ToolFinished(ToolFinishedEvent {
            agent_id: "a".into(),
            id: "r1".into(),
            call_id: "c1".into(),
            name: "sh".into(),
            content: vec![ToolResultBlock::Text("done".into())],
            is_error: false,
            ended_at: "2026-01-01T00:00:05Z".into(),
        }));
        conv.read(|d| {
            let rec = d.record_at(1).unwrap();
            let ContentBlock::ToolResult(r1) = &rec.prompt.content[0] else {
                panic!("expected tool result");
            };
            assert_eq!(r1.started_at.as_deref(), Some("2026-01-01T00:00:01Z"));
            assert_eq!(r1.ended_at.as_deref(), Some("2026-01-01T00:00:05Z"));
        });
    }

    #[test]
    fn context_messages_respect_settled_compaction_and_patch_round_trip() {
        let server = Conversation::new_empty();
        let client = Conversation::new_empty();
        client.apply_snapshot(server.read(|d| d.snapshot_window(SNAPSHOT_WINDOW)));
        let (base_epoch, base_seq) = server.read(|d| (d.meta.epoch.clone(), d.meta.seq));

        for id in ["r1", "r2", "r3"] {
            server.project(AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: "a".into(),
                id: id.into(),
                prompt: CorePrompt {
                    role: Role::User,
                    content: vec![ContentBlock::Text(id.into())],
                    extra_json: None,
                },
                created_at: "2026-01-01T00:00:00Z".into(),
                inbox_id: None,
            }));
        }
        server.project(AgentEvent::Compacted(CompactedEvent {
            agent_id: "a".into(),
            id: "sum".into(),
            content: vec![ContentBlock::Text("summary".into())],
            kept_from: Some("r3".into()),
            usage: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        }));
        server.project(AgentEvent::UserPrompt(UserPromptEvent {
            agent_id: "a".into(),
            id: "r4".into(),
            prompt: CorePrompt {
                role: Role::User,
                content: vec![ContentBlock::Text("r4".into())],
                extra_json: None,
            },
            created_at: "2026-01-01T00:00:00Z".into(),
            inbox_id: None,
        }));
        server.project(AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: "a".into(),
            status: Status::Idle,
            inbox_id: None,
        }));
        server.project(AgentEvent::InboxQueued(InboxQueuedEvent {
            agent_id: "a".into(),
            entry: InboxEntry {
                id: "i1".into(),
                role: Role::User,
                content: vec![ContentBlock::Text("queued".into())],
                sent_at: "2026-01-01T00:00:00Z".into(),
                extra_json: None,
                taken: None,
                notification: false,
            },
        }));
        server.project(AgentEvent::InboxRemoved(InboxRemovedEvent {
            agent_id: "a".into(),
            id: "i1".into(),
        }));

        let patch = server
            .read(|s| s.patch_since(&base_epoch, base_seq))
            .expect("same epoch")
            .expect("has diff");
        client.apply_patch(patch);

        server.read(|s| {
            client.read(|c| {
                assert_eq!(s.all_records(), c.all_records());
                assert_eq!(s.meta.state, c.meta.state);
                assert_eq!(s.meta.inbox, c.meta.inbox);
                let ids: Vec<_> = c.context_messages().into_iter().map(|m| m.id).collect();
                assert_eq!(ids, vec!["sum", "r3", "r4"]);
            });
        });
    }

    #[test]
    fn fts5_trigram_search_and_short_query_fallback_work() {
        let conv = Conversation::new_empty();
        for (id, body) in [
            ("r0", "alpha beta gamma"),
            ("r1", "重构 persist 存储引擎 foo-bar::baz"),
            ("r2", "ok short reply"),
        ] {
            conv.project(AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: "a".into(),
                id: id.into(),
                prompt: CorePrompt {
                    role: Role::User,
                    content: vec![
                        ContentBlock::Text(body.into()),
                        ContentBlock::Info("[time: 2026-12-06T00:00:00Z]".into()),
                    ],
                    extra_json: None,
                },
                created_at: "2026-12-06T00:00:00Z".into(),
                inbox_id: None,
            }));
        }

        conv.read(|d| {
            // FTS5 trigram matches CJK >=3 chars and punctuated code symbols.
            let cjk_hits = d.search("存储引擎", 10);
            assert_eq!(cjk_hits.len(), 1);
            assert_eq!(cjk_hits[0].id, "r1");

            let sym_hits = d.search("foo-bar::baz", 10);
            assert_eq!(sym_hits.len(), 1);
            assert_eq!(sym_hits[0].id, "r1");

            // Info annotations must NOT pollute search results.
            assert!(d.search("2026-12-06T00", 10).is_empty());

            // 1-2 char short queries fall back to bounded reverse scan.
            let short_cjk = d.search("重构", 10);
            assert_eq!(short_cjk.len(), 1);
            assert_eq!(short_cjk[0].id, "r1");

            let short_ascii = d.search("ok", 10);
            assert_eq!(short_ascii.len(), 1);
            assert_eq!(short_ascii[0].id, "r2");
        });
    }

    #[test]
    fn windowed_snapshot_and_sparse_page_fill_work() {
        let server = Conversation::new_empty();
        for i in 0..250usize {
            server.project(AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: "a".into(),
                id: format!("r{i}"),
                prompt: CorePrompt {
                    role: Role::User,
                    content: vec![ContentBlock::Text(format!("msg {i}"))],
                    extra_json: None,
                },
                created_at: "2026-12-06T00:00:00Z".into(),
                inbox_id: None,
            }));
        }

        let snap = server.read(|d| d.snapshot_window(SNAPSHOT_WINDOW));
        assert_eq!(snap.row_count, 250);
        assert_eq!(snap.records.len(), SNAPSHOT_WINDOW);
        assert_eq!(snap.records.first().unwrap().0, 50);

        let client = Conversation::new_empty();
        assert_eq!(client.apply_snapshot(snap), RowMove::Whole);
        client.read(|c| {
            assert_eq!(c.row_count(), 250);
            assert!(c.record_at(10).is_none());
            assert_eq!(c.record_at(249).unwrap().id, "r249");
        });

        let (epoch, page) = server.read(|d| d.fetch_page(0, 50));
        assert_eq!(page.len(), 50);
        let mv = client.apply_page(&epoch, page).expect("fills rows");
        assert!(matches!(mv, RowMove::Rows { listing: None, .. }));
        client.read(|c| {
            assert_eq!(c.record_at(10).unwrap().id, "r10");
        });
    }
}
