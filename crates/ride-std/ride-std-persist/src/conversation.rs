//! Single-writer conversation state, event projection, context slicing, and
//! incremental patch computation.

use crate::channels::AgentEvent;
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, PromptDelta, Role, ToolResultBlock, Usage,
};
use crate::types::{
    InboxEntry, MAX_NAMED_ROWS, Prompt, Record, RowMove, Spent, State, Status, status_name,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

/// How long a recovery window lasts, and how many restarts within it are
/// tried before the breaker stops resuming a turn that keeps dying.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

const BROADCAST_CAP: usize = 512;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// Complete serialized state of one agent's conversation (`snapshot.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConversationData {
    pub epoch: String,
    pub seq: u64,
    pub records: Vec<Record>,
    pub record_seq: Vec<u64>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
    pub config: Config,
    pub spent: Spent,
    pub extensions: BTreeMap<String, serde_json::Value>,
    pub recovery_count: u32,
    pub recovery_window_at: Option<i64>,
}

/// Incremental catch-up delta sent when the subscriber shares the current `epoch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchData {
    pub epoch: String,
    pub seq: u64,
    pub len: usize,
    pub records: Vec<(usize, Record)>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
}

impl ConversationData {
    pub fn new() -> Self {
        Self {
            epoch: Uuid::new_v4().to_string(),
            ..Self::default()
        }
    }

    pub fn ensure_invariants(&mut self) {
        if self.epoch.is_empty() {
            self.epoch = Uuid::new_v4().to_string();
        }
        self.record_seq.resize(self.records.len(), self.seq);
    }

    pub fn row_count(&self) -> usize {
        self.records.len()
    }

    pub fn record_at(&self, at: usize) -> Option<Record> {
        self.records.get(at).cloned()
    }

    pub fn place_of(&self, id: &str) -> Option<usize> {
        self.records.iter().rposition(|r| r.id == id)
    }

    pub fn record_by_id(&self, id: &str) -> Option<Record> {
        self.place_of(id).and_then(|at| self.record_at(at))
    }

    pub fn last_id(&self) -> Option<String> {
        self.records.last().map(|r| r.id.clone())
    }

    pub fn last_created_at(&self) -> Option<String> {
        self.records.last().map(|r| r.created_at.clone())
    }

    pub fn owner_row(&self, at: usize) -> usize {
        (0..=at)
            .rev()
            .find(|&i| self.records.get(i).is_some_and(is_visible_row))
            .unwrap_or(at)
    }

    pub fn results_of(&self, at: usize) -> Vec<Record> {
        if !self.records.get(at).is_some_and(is_visible_row) {
            return Vec::new();
        }
        self.records[at + 1..]
            .iter()
            .take_while(|r| !is_visible_row(r))
            .cloned()
            .collect()
    }

    /// The state a turn goes on from: its last settled compaction summary, the
    /// kept tail starting at `kept_from`, then everything after the summary.
    pub fn context_entries(&self) -> Vec<Record> {
        let Some(summary_at) = self
            .records
            .iter()
            .rposition(|r| r.state == State::Done && matches!(r.prompt, Prompt::Compaction(_)))
        else {
            return self.records.clone();
        };
        let summary = &self.records[summary_at];
        let kept_from = match &summary.prompt {
            Prompt::Compaction(c) => c
                .kept_from
                .as_deref()
                .and_then(|id| self.place_of(id))
                .filter(|&kept| kept < summary_at)
                .unwrap_or(summary_at),
            _ => summary_at,
        };
        let mut context = Vec::with_capacity(self.records.len() - kept_from + 1);
        context.push(summary.clone());
        for rec in &self.records[kept_from..summary_at] {
            if !matches!(rec.prompt, Prompt::Compaction(_)) {
                context.push(rec.clone());
            }
        }
        context.extend(self.records[summary_at + 1..].iter().cloned());
        context
    }

    pub fn page(&self, before: Option<&str>, limit: u32) -> Result<Vec<Record>, String> {
        let end = match before {
            Some(record) => self
                .place_of(record)
                .ok_or_else(|| format!("record `{record}` is not in this history"))?,
            None => self.records.len(),
        };
        let start = end.saturating_sub(limit as usize);
        Ok(self.records[start..end].to_vec())
    }

    pub fn search(&self, query: &str, limit: u32) -> Vec<Record> {
        let needle = query.to_lowercase();
        let mut hits = Vec::new();
        for record in &self.records {
            if serde_json::to_string(record)
                .unwrap_or_default()
                .to_lowercase()
                .contains(&needle)
            {
                hits.push(record.clone());
                if hits.len() >= limit as usize {
                    break;
                }
            }
        }
        hits
    }

    pub fn live_stamp(&self) -> String {
        use std::fmt::Write as _;
        let mut stamp = String::new();
        let _ = write!(
            stamp,
            "{}|{}|{}",
            self.inbox.len(),
            self.records.len(),
            self.state.as_ref().map_or("", status_name)
        );
        stamp
    }

    fn add_spent(&mut self, usage: Usage) {
        let add = |slot: &mut Option<u64>, val: Option<u32>| {
            if let Some(n) = val {
                *slot = Some(slot.unwrap_or(0) + u64::from(n));
            }
        };
        add(&mut self.spent.input_tokens, usage.input_tokens);
        add(&mut self.spent.output_tokens, usage.output_tokens);
        add(&mut self.spent.cache_read_tokens, usage.cache_read_tokens);
        add(&mut self.spent.cache_write_tokens, usage.cache_write_tokens);
    }

    pub fn record_recovery_attempt(&mut self, now_secs: i64) -> bool {
        if self
            .recovery_window_at
            .is_none_or(|at| now_secs - at > RECOVERY_WINDOW_SECS)
        {
            self.recovery_window_at = Some(now_secs);
            self.recovery_count = 1;
            self.seq += 1;
            return true;
        }
        if self.recovery_count >= RECOVERY_MAX_ATTEMPTS {
            return false;
        }
        self.recovery_count += 1;
        self.seq += 1;
        true
    }

    /// Projects one domain event onto this conversation state. Returns the
    /// resulting row movement when the state changed.
    pub fn apply_event(
        &mut self,
        event: &AgentEvent,
        explicit_seq: Option<u64>,
    ) -> Option<RowMove> {
        self.ensure_invariants();
        let seq = explicit_seq.unwrap_or_else(|| self.seq + 1);
        let mv = match event {
            AgentEvent::EntryAppended(ev) => {
                let mut entry = ev.entry.clone();
                if entry.parent_id.is_none() {
                    entry.parent_id = self.last_id();
                }
                strip_record_images(&mut entry);
                if entry.state != State::Writing
                    && let Some(usage) = entry.usage()
                {
                    self.add_spent(usage);
                }
                let at = self.records.len();
                self.records.push(entry);
                self.record_seq.push(seq);
                let owner = self.owner_row(at);
                let changed = if owner < at {
                    vec![owner, at]
                } else {
                    vec![at]
                };
                RowMove::Rows {
                    listing: Some(self.records.len()),
                    changed,
                }
            }
            AgentEvent::EntryRewritten(ev) => {
                let at = self.place_of(&ev.entry.id)?;
                let mut entry = ev.entry.clone();
                entry.parent_id = self.records[at]
                    .parent_id
                    .clone()
                    .or_else(|| entry.parent_id.take());
                strip_record_images(&mut entry);
                if entry.state != State::Writing
                    && let Some(usage) = entry.usage()
                {
                    self.add_spent(usage);
                }
                self.records[at] = entry;
                self.record_seq[at] = seq;
                RowMove::Rows {
                    listing: None,
                    changed: vec![self.owner_row(at)],
                }
            }
            AgentEvent::DraftDelta(ev) => self.apply_draft_delta(&ev.delta, seq)?,
            AgentEvent::ToolOutput(ev) => self.apply_tool_output(&ev.call_id, &ev.chunk, seq)?,
            AgentEvent::ThinkingMarked(ev) => {
                self.apply_thinking_marked(ev.started_at.as_deref(), ev.ended_at.as_deref(), seq)?
            }
            AgentEvent::DraftEnded(_) => return None,
            AgentEvent::StatusChanged(ev) => {
                let next = match &ev.status {
                    Status::Failed(_) => Status::Interrupted,
                    other => other.clone(),
                };
                if self.state.as_ref() == Some(&next) {
                    return None;
                }
                self.state = Some(next);
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::ConfigChanged(ev) => {
                if ev.model.is_some()
                    && self.config.model == ev.model
                    && self.config.effort == ev.effort
                {
                    return None;
                }
                self.config.model = ev.model.clone();
                self.config.effort = ev.effort.clone();
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::InboxQueued(ev) => {
                let mut entry = ev.entry.clone();
                strip_blocks(&mut entry.content);
                self.inbox.push(entry);
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::InboxRemoved(ev) => {
                let pos = self.inbox.iter().position(|e| e.id == ev.id)?;
                self.inbox.remove(pos);
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::RecoveryReset(_) => {
                if self.recovery_count == 0 && self.recovery_window_at.is_none() {
                    return None;
                }
                self.recovery_count = 0;
                self.recovery_window_at = None;
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
        };
        self.seq = self.seq.max(seq);
        Some(mv)
    }

    fn apply_draft_delta(&mut self, delta: &PromptDelta, seq: u64) -> Option<RowMove> {
        let at = self
            .records
            .iter()
            .rposition(|r| r.state == State::Writing && is_visible_row(r))?;
        let blocks = record_blocks_mut(&mut self.records[at])?;
        match delta {
            PromptDelta::Text(more) => match blocks.last_mut() {
                Some(ContentBlock::Text(text)) => text.push_str(more),
                _ => blocks.push(ContentBlock::Text(more.clone())),
            },
            PromptDelta::Thinking(more) => match blocks.last_mut() {
                Some(ContentBlock::Thinking(held)) => {
                    held.text.push_str(&more.text);
                    if more.signature.is_some() {
                        held.signature = more.signature.clone();
                    }
                }
                _ => blocks.push(ContentBlock::Thinking(more.clone())),
            },
            PromptDelta::ToolCallStop(call) => {
                blocks.push(ContentBlock::ToolCall(call.clone()));
            }
            PromptDelta::ToolCallStart(_)
            | PromptDelta::ToolCallArgument(_)
            | PromptDelta::Usage(_)
            | PromptDelta::Finish(_) => return None,
        }
        self.record_seq[at] = seq;
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn apply_tool_output(&mut self, call_id: &str, chunk: &str, seq: u64) -> Option<RowMove> {
        if chunk.is_empty() {
            return None;
        }
        let at = self.records.iter().rposition(|r| {
            r.state == State::Writing
                && matches!(
                    r.content().first(),
                    Some(ContentBlock::ToolResult(tr)) if tr.tool_use_id == call_id
                )
        })?;
        let blocks = record_blocks_mut(&mut self.records[at])?;
        let Some(ContentBlock::ToolResult(tr)) = blocks.first_mut() else {
            return None;
        };
        match tr.content.last_mut() {
            Some(ToolResultBlock::Text(text)) => text.push_str(chunk),
            _ => tr.content.push(ToolResultBlock::Text(chunk.to_string())),
        }
        self.record_seq[at] = seq;
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn apply_thinking_marked(
        &mut self,
        started_at: Option<&str>,
        ended_at: Option<&str>,
        seq: u64,
    ) -> Option<RowMove> {
        let at = self
            .records
            .iter()
            .rposition(|r| r.state == State::Writing && is_visible_row(r))?;
        let record = &mut self.records[at];
        let mut changed = false;
        if let Some(at_ts) = started_at
            && record.thinking_started_at.as_deref() != Some(at_ts)
        {
            record.thinking_started_at = Some(at_ts.to_string());
            changed = true;
        }
        if let Some(at_ts) = ended_at
            && record.thinking_ended_at.as_deref() != Some(at_ts)
        {
            record.thinking_ended_at = Some(at_ts.to_string());
            changed = true;
        }
        if !changed {
            return None;
        }
        self.record_seq[at] = seq;
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    /// Computes an incremental patch from `(epoch, since_seq)`:
    /// - `None`: epoch mismatch or client ahead — caller must send full `Snapshot`.
    /// - `Some(None)`: already at `self.seq` — nothing to send.
    /// - `Some(Some(patch))`: changed records + current inbox & status.
    pub fn patch_since(&self, epoch: &str, since_seq: u64) -> Option<Option<PatchData>> {
        if self.epoch.is_empty() || epoch != self.epoch || since_seq > self.seq {
            return None;
        }
        if since_seq == self.seq {
            return Some(None);
        }
        let records = self
            .records
            .iter()
            .enumerate()
            .filter(|(i, _)| self.record_seq.get(*i).copied().unwrap_or(0) > since_seq)
            .map(|(i, rec)| (i, rec.clone()))
            .collect();
        Some(Some(PatchData {
            epoch: self.epoch.clone(),
            seq: self.seq,
            len: self.records.len(),
            records,
            inbox: self.inbox.clone(),
            state: self.state.clone(),
        }))
    }

    pub fn replace_snapshot(&mut self, mut data: ConversationData) -> RowMove {
        data.ensure_invariants();
        *self = data;
        RowMove::Whole
    }

    pub fn apply_patch(&mut self, patch: PatchData) -> RowMove {
        self.ensure_invariants();
        let was_empty = self.seq == 0 && self.records.is_empty();
        let prev_len = self.records.len();
        self.epoch = patch.epoch;
        self.seq = patch.seq;
        self.inbox = patch.inbox;
        self.state = patch.state;

        let mut whole = was_empty;
        let mut changed = BTreeSet::new();
        for (at, record) in patch.records {
            if at < self.records.len() {
                self.records[at] = record;
                self.record_seq[at] = self.seq;
            } else if at == self.records.len() {
                self.records.push(record);
                self.record_seq.push(self.seq);
            } else {
                whole = true;
                break;
            }
            if !whole {
                changed.insert(self.owner_row(at));
                changed.insert(at);
            }
        }
        if self.records.len() > patch.len {
            self.records.truncate(patch.len);
            self.record_seq.truncate(patch.len);
        } else if self.records.len() < patch.len {
            whole = true;
        }
        if whole || changed.len() > MAX_NAMED_ROWS {
            RowMove::Whole
        } else {
            RowMove::Rows {
                listing: (self.records.len() != prev_len).then_some(self.records.len()),
                changed: changed.into_iter().collect(),
            }
        }
    }
}

pub fn is_visible_row(record: &Record) -> bool {
    !matches!(&record.prompt, Prompt::Provider(p) if p.role == Role::ToolResult)
}

fn record_blocks_mut(record: &mut Record) -> Option<&mut Vec<ContentBlock>> {
    match &mut record.prompt {
        Prompt::Provider(p) => Some(&mut p.content),
        Prompt::Compaction(c) => Some(&mut c.content),
        Prompt::Notice(_) => None,
    }
}

fn strip_record_images(record: &mut Record) {
    if let Some(blocks) = record_blocks_mut(record) {
        strip_blocks(blocks);
    }
}

fn strip_blocks(blocks: &mut Vec<ContentBlock>) {
    blocks.retain(|block| !matches!(block, ContentBlock::Image(ImageSource::Base64(_))));
    for block in blocks {
        if let ContentBlock::ToolResult(result) = block {
            result
                .content
                .retain(|item| !matches!(item, ToolResultBlock::Image(ImageSource::Base64(_))));
        }
    }
}

/// Thread-safe handle to one open conversation plus its live event stream.
#[derive(Clone)]
pub struct Conversation {
    data: Arc<Mutex<ConversationData>>,
    events: broadcast::Sender<(u64, AgentEvent)>,
}

impl Conversation {
    pub fn new(mut data: ConversationData) -> Self {
        data.ensure_invariants();
        let (events, _) = broadcast::channel(BROADCAST_CAP);
        Self {
            data: Arc::new(Mutex::new(data)),
            events,
        }
    }

    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.data) as usize as u64
    }

    pub fn data_arc(&self) -> Arc<Mutex<ConversationData>> {
        Arc::clone(&self.data)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(u64, AgentEvent)> {
        self.events.subscribe()
    }

    pub fn read<T>(&self, f: impl FnOnce(&ConversationData) -> T) -> T {
        let guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    pub fn mutate<T>(&self, f: impl FnOnce(&mut ConversationData) -> T) -> T {
        let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    /// Daemon-side projection: assigns `parent_id`, mutates state, and
    /// broadcasts `(seq, event)` under the lock so subscribers preserve order.
    pub fn project(&self, mut event: AgentEvent) -> Option<(u64, RowMove, bool)> {
        let streaming = matches!(event, AgentEvent::DraftDelta(_) | AgentEvent::ToolOutput(_));
        let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        if let AgentEvent::EntryAppended(ev) = &mut event {
            ev.entry.parent_id = guard.last_id();
        }
        let mv = guard.apply_event(&event, None)?;
        let seq = guard.seq;
        let _ = self.events.send((seq, event));
        Some((seq, mv, streaming))
    }

    pub fn apply_remote_event(&self, seq: u64, event: &AgentEvent) -> Option<(RowMove, bool)> {
        let streaming = matches!(event, AgentEvent::DraftDelta(_) | AgentEvent::ToolOutput(_));
        let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        let mv = guard.apply_event(event, Some(seq))?;
        Some((mv, streaming))
    }

    pub fn apply_snapshot(&self, snapshot: ConversationData) -> RowMove {
        self.mutate(|data| data.replace_snapshot(snapshot))
    }

    pub fn apply_patch(&self, patch: PatchData) -> RowMove {
        self.mutate(|data| data.apply_patch(patch))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_persist::types::{
        Compaction, DraftDeltaEvent, InboxQueuedEvent, InboxRemovedEvent, RecordEvent,
        StatusChangedEvent, ToolOutputEvent,
    };
    use crate::ride::std_provider::types::{
        Base64Image, Prompt as CorePrompt, Thinking, ToolCall, ToolResult,
    };

    fn provider_record(id: &str, role: Role, state: State, content: Vec<ContentBlock>) -> Record {
        Record {
            id: id.to_string(),
            parent_id: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            prompt: Prompt::Provider(CorePrompt {
                role,
                content,
                extra_json: None,
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    #[test]
    fn append_rewrite_and_streaming_deltas_converge() {
        let server = Conversation::new(ConversationData::new());
        let client = Conversation::new(ConversationData::new());
        let snap = server.read(|d| d.clone());
        assert_eq!(client.apply_snapshot(snap), RowMove::Whole);

        let user = provider_record(
            "u1",
            Role::User,
            State::Done,
            vec![ContentBlock::Text("hi".into())],
        );
        let assistant = provider_record("a1", Role::Assistant, State::Writing, Vec::new());
        let mut rx = server.subscribe();

        let mv_u = server.project(AgentEvent::EntryAppended(RecordEvent {
            agent_id: "a".into(),
            entry: user,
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

        let mv_a = server.project(AgentEvent::EntryAppended(RecordEvent {
            agent_id: "a".into(),
            entry: assistant,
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

        server.project(AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a".into(),
            delta: PromptDelta::Thinking(Thinking {
                text: "let me ".into(),
                signature: Some("sig".into()),
            }),
        }));
        server.project(AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a".into(),
            delta: PromptDelta::Text("hel".into()),
        }));
        server.project(AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a".into(),
            delta: PromptDelta::Text("lo".into()),
        }));
        server.project(AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a".into(),
            delta: PromptDelta::ToolCallStop(ToolCall {
                id: "c1".into(),
                name: "ls".into(),
                input_json: "{}".into(),
                display: None,
            }),
        }));

        let mut settled = server.read(|d| d.record_at(1).unwrap());
        settled.state = State::Done;
        settled.output_tokens = Some(42);
        settled.parent_id = None;
        server.project(AgentEvent::EntryRewritten(RecordEvent {
            agent_id: "a".into(),
            entry: settled,
        }));

        while let Ok((seq, ev)) = rx.try_recv() {
            client.apply_remote_event(seq, &ev);
        }

        server.read(|s| {
            client.read(|c| {
                assert_eq!(s.seq, c.seq);
                assert_eq!(s.records, c.records);
                assert_eq!(s.spent, c.spent);
                assert_eq!(c.records[1].parent_id.as_deref(), Some("u1"));
                assert_eq!(c.spent.output_tokens, Some(42));
            });
        });
    }

    #[test]
    fn concurrent_tool_outputs_and_row_move_ownership() {
        let conv = Conversation::new(ConversationData::new());
        let call = provider_record(
            "call",
            Role::Assistant,
            State::Done,
            vec![ContentBlock::Text("running".into())],
        );
        let tr1 = provider_record(
            "r1",
            Role::ToolResult,
            State::Writing,
            vec![ContentBlock::ToolResult(ToolResult {
                tool_use_id: "c1".into(),
                name: "sh".into(),
                content: vec![ToolResultBlock::Image(ImageSource::Base64(Base64Image {
                    media_type: "image/png".into(),
                    data: "xxx".into(),
                }))],
                is_error: false,
                started_at: None,
                ended_at: None,
            })],
        );
        let tr2 = provider_record(
            "r2",
            Role::ToolResult,
            State::Writing,
            vec![ContentBlock::ToolResult(ToolResult {
                tool_use_id: "c2".into(),
                name: "sh".into(),
                content: Vec::new(),
                is_error: false,
                started_at: None,
                ended_at: None,
            })],
        );
        conv.project(AgentEvent::EntryAppended(RecordEvent {
            agent_id: "a".into(),
            entry: call,
        }));
        let (_, mv1, _) = conv
            .project(AgentEvent::EntryAppended(RecordEvent {
                agent_id: "a".into(),
                entry: tr1,
            }))
            .unwrap();
        assert_eq!(
            mv1,
            RowMove::Rows {
                listing: Some(2),
                changed: vec![0, 1]
            }
        );
        conv.project(AgentEvent::EntryAppended(RecordEvent {
            agent_id: "a".into(),
            entry: tr2,
        }));

        // Both concurrent results receive chunks cleanly.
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
            // Inline base64 image was stripped; output text landed.
            assert_eq!(r1.content, vec![ToolResultBlock::Text("out1".into())]);
            let ContentBlock::ToolResult(r2) = &results[1].content()[0] else {
                panic!("expected tool result");
            };
            assert_eq!(r2.content, vec![ToolResultBlock::Text("out2".into())]);
        });
    }

    #[test]
    fn context_entries_respect_settled_compaction_and_patch_round_trip() {
        let server = Conversation::new(ConversationData::new());
        let client = Conversation::new(ConversationData::new());
        client.apply_snapshot(server.read(|d| d.clone()));
        let (base_epoch, base_seq) = server.read(|d| (d.epoch.clone(), d.seq));

        for id in ["r1", "r2", "r3"] {
            server.project(AgentEvent::EntryAppended(RecordEvent {
                agent_id: "a".into(),
                entry: provider_record(
                    id,
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text(id.into())],
                ),
            }));
        }
        server.project(AgentEvent::EntryAppended(RecordEvent {
            agent_id: "a".into(),
            entry: Record {
                id: "sum".into(),
                parent_id: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                prompt: Prompt::Compaction(Compaction {
                    content: vec![ContentBlock::Text("summary".into())],
                    kept_from: Some("r3".into()),
                }),
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                state: State::Done,
                thinking_started_at: None,
                thinking_ended_at: None,
            },
        }));
        server.project(AgentEvent::EntryAppended(RecordEvent {
            agent_id: "a".into(),
            entry: provider_record(
                "r4",
                Role::User,
                State::Done,
                vec![ContentBlock::Text("r4".into())],
            ),
        }));
        server.project(AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: "a".into(),
            status: Status::Idle,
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
                assert_eq!(s.records, c.records);
                assert_eq!(s.state, c.state);
                assert_eq!(s.inbox, c.inbox);
                let ids: Vec<_> = c.context_entries().into_iter().map(|r| r.id).collect();
                assert_eq!(ids, vec!["sum", "r3", "r4"]);
            });
        });
    }
}
