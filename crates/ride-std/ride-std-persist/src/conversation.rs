//! Single-writer conversation state, event projection, context slicing, and
//! incremental patch computation.

use crate::channels::{AgentEvent, ContextMessage, NoticeAppendedEvent, RecordCutEvent};
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Prompt as CorePrompt, PromptDelta, Role, ToolResult,
    ToolResultBlock, Usage,
};
use crate::types::{
    InboxEntry, MAX_NAMED_ROWS, Record, RowMove, Spent, State, Status, status_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

pub use crate::recovery::{RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS};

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

    /// The settled tail of records starting at the latest settled compaction
    /// summary (plus its `kept_from` tail), or all records if none.
    pub fn context_slice(&self) -> Vec<Record> {
        let Some(summary_at) = self
            .records
            .iter()
            .rposition(|r| r.state == State::Done && r.is_compaction())
        else {
            return self.records.clone();
        };
        let summary = &self.records[summary_at];
        let kept_from = summary
            .kept_from()
            .as_deref()
            .and_then(|id| self.place_of(id))
            .filter(|&kept| kept < summary_at)
            .unwrap_or(summary_at);
        let mut context = Vec::with_capacity(self.records.len() - kept_from + 1);
        context.push(summary.clone());
        for rec in &self.records[kept_from..summary_at] {
            if !rec.is_compaction() {
                context.push(rec.clone());
            }
        }
        context.extend(self.records[summary_at + 1..].iter().cloned());
        context
    }

    /// Context prompts ready for `ride-std-agent`'s turn loop, filtering out
    /// notices, unfinished compactions, and empty records.
    pub fn context_messages(&self) -> Vec<ContextMessage> {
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

    /// Last non-empty assistant answer since the most recent user prompt or
    /// compaction checkpoint, matching subagent completion extraction.
    pub fn last_answer(&self) -> Option<String> {
        for rec in self.records.iter().rev() {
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
        None
    }

    pub fn reset_recovery(&mut self) {
        if self.recovery_count != 0 || self.recovery_window_at.is_some() {
            self.recovery_count = 0;
            self.recovery_window_at = None;
            self.seq += 1;
        }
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

    fn push_record(&mut self, mut entry: Record, seq: u64) -> RowMove {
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
            AgentEvent::UserPrompt(ev) => self.apply_user_prompt(ev, seq),
            AgentEvent::AssistantStarted(ev) => self.push_record(
                plain_record(
                    ev.id.clone(),
                    ev.created_at.clone(),
                    empty_prompt(Role::Assistant),
                    State::Writing,
                    None,
                ),
                seq,
            ),
            AgentEvent::DraftDelta(ev) => self.apply_draft_delta(&ev.delta, seq)?,
            AgentEvent::ThinkingMarked(ev) => {
                self.apply_thinking_marked(ev.started_at.as_deref(), ev.ended_at.as_deref(), seq)?
            }
            AgentEvent::AssistantFinished(ev) => self.apply_assistant_finished(ev, seq)?,
            AgentEvent::ToolStarted(ev) => self.apply_tool_started(ev, seq),
            AgentEvent::ToolOutput(ev) => self.apply_tool_output(&ev.call_id, &ev.chunk, seq)?,
            AgentEvent::ToolFinished(ev) => self.apply_tool_finished(ev, seq)?,
            AgentEvent::Compacted(ev) => self.apply_compacted(ev, seq),
            AgentEvent::NoticeAppended(ev) => self.apply_notice(ev, seq),
            AgentEvent::RecordCut(ev) => self.apply_record_cut(ev, seq)?,
            AgentEvent::OwedToolResults(ev) => self.push_record(
                plain_record(
                    ev.id.clone(),
                    ev.created_at.clone(),
                    CorePrompt {
                        role: Role::ToolResult,
                        content: ev
                            .results
                            .iter()
                            .cloned()
                            .map(ContentBlock::ToolResult)
                            .collect(),
                        extra_json: None,
                    },
                    State::Done,
                    None,
                ),
                seq,
            ),
            AgentEvent::RecoveryPrompted(ev) => self.push_record(
                plain_record(
                    ev.id.clone(),
                    ev.created_at.clone(),
                    CorePrompt {
                        role: Role::User,
                        content: vec![ContentBlock::Text(ev.text.clone())],
                        extra_json: None,
                    },
                    State::Done,
                    None,
                ),
                seq,
            ),
            AgentEvent::StatusChanged(ev) => self.apply_status_changed(&ev.status)?,
            AgentEvent::ConfigChanged(ev) => self.apply_config_changed(ev)?,
            AgentEvent::InboxQueued(ev) => self.apply_inbox_queued(ev),
            AgentEvent::InboxRemoved(ev) => self.apply_inbox_removed(&ev.id)?,
            AgentEvent::AgentDeleted(_) | AgentEvent::TurnDetached(_) => return None,
        };
        self.seq = self.seq.max(seq);
        Some(mv)
    }

    fn apply_user_prompt(
        &mut self,
        ev: &crate::ride::std_agent::events::UserPromptEvent,
        seq: u64,
    ) -> RowMove {
        if let Some(inbox_id) = &ev.inbox_id
            && let Some(pos) = self.inbox.iter().position(|e| e.id == *inbox_id)
        {
            self.inbox.remove(pos);
        }
        self.recovery_count = 0;
        self.recovery_window_at = None;
        self.state = Some(Status::Answering);
        self.push_record(
            plain_record(
                ev.id.clone(),
                ev.created_at.clone(),
                ev.prompt.clone(),
                State::Done,
                None,
            ),
            seq,
        )
    }

    fn apply_assistant_finished(
        &mut self,
        ev: &crate::ride::std_agent::events::AssistantFinishedEvent,
        seq: u64,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let rec = &mut self.records[at];
        rec.prompt.content = ev.content.clone();
        rec.state = State::Done;
        if let Some(usage) = ev.usage {
            rec.input_tokens = usage.input_tokens;
            rec.output_tokens = usage.output_tokens;
            rec.cache_read_tokens = usage.cache_read_tokens;
            rec.cache_write_tokens = usage.cache_write_tokens;
        }
        if ev.thinking_started_at.is_some() {
            rec.thinking_started_at = ev.thinking_started_at.clone();
        }
        if ev.thinking_ended_at.is_some() {
            rec.thinking_ended_at = ev.thinking_ended_at.clone();
        }
        strip_record_images(rec);
        self.record_seq[at] = seq;
        if let Some(usage) = ev.usage {
            self.add_spent(usage);
        }
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn apply_tool_started(
        &mut self,
        ev: &crate::ride::std_agent::events::ToolStartedEvent,
        seq: u64,
    ) -> RowMove {
        self.push_record(
            plain_record(
                ev.id.clone(),
                ev.created_at.clone(),
                CorePrompt {
                    role: Role::ToolResult,
                    content: vec![ContentBlock::ToolResult(ToolResult {
                        tool_use_id: ev.call_id.clone(),
                        name: ev.name.clone(),
                        content: Vec::new(),
                        is_error: false,
                        started_at: Some(ev.created_at.clone()),
                        ended_at: None,
                    })],
                    extra_json: None,
                },
                State::Writing,
                None,
            ),
            seq,
        )
    }

    fn apply_tool_finished(
        &mut self,
        ev: &crate::ride::std_agent::events::ToolFinishedEvent,
        seq: u64,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let started_at = match self.records[at].prompt.content.first() {
            Some(ContentBlock::ToolResult(kept)) => kept.started_at.clone(),
            _ => Some(self.records[at].created_at.clone()),
        };
        let rec = &mut self.records[at];
        rec.prompt = CorePrompt {
            role: Role::ToolResult,
            content: vec![ContentBlock::ToolResult(ToolResult {
                tool_use_id: ev.call_id.clone(),
                name: ev.name.clone(),
                content: ev.content.clone(),
                is_error: ev.is_error,
                started_at,
                ended_at: Some(ev.ended_at.clone()),
            })],
            extra_json: None,
        };
        rec.state = State::Done;
        strip_record_images(rec);
        self.record_seq[at] = seq;
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn apply_compacted(
        &mut self,
        ev: &crate::ride::std_agent::events::CompactedEvent,
        seq: u64,
    ) -> RowMove {
        let mut extra = Map::new();
        extra.insert("kind".into(), Value::String("compaction".into()));
        if let Some(id) = &ev.kept_from {
            extra.insert("kept_from".into(), Value::String(id.clone()));
        }
        self.push_record(
            plain_record(
                ev.id.clone(),
                ev.created_at.clone(),
                CorePrompt {
                    role: Role::User,
                    content: ev.content.clone(),
                    extra_json: Some(Value::Object(extra).to_string()),
                },
                State::Done,
                ev.usage,
            ),
            seq,
        )
    }

    fn apply_notice(&mut self, ev: &NoticeAppendedEvent, seq: u64) -> RowMove {
        let extra = serde_json::json!({
            "kind": "notice",
            "notice": ev.kind,
        });
        let content = ev
            .message
            .clone()
            .into_iter()
            .map(ContentBlock::Text)
            .collect();
        self.push_record(
            plain_record(
                ev.id.clone(),
                ev.created_at.clone(),
                CorePrompt {
                    role: Role::System,
                    content,
                    extra_json: Some(extra.to_string()),
                },
                State::Done,
                None,
            ),
            seq,
        )
    }

    fn apply_record_cut(&mut self, ev: &RecordCutEvent, seq: u64) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let rec = &mut self.records[at];
        if let Some(content) = &ev.content {
            rec.prompt.content = content.clone();
        }
        if rec.thinking_started_at.is_some() && rec.thinking_ended_at.is_none() {
            rec.thinking_ended_at = Some(ev.ended_at.clone());
        }
        rec.state = State::Cut;
        strip_record_images(rec);
        self.record_seq[at] = seq;
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn apply_status_changed(&mut self, status: &Status) -> Option<RowMove> {
        let next = match status {
            Status::Failed(_) => Status::Interrupted,
            other => other.clone(),
        };
        if self.state.as_ref() == Some(&next) {
            return None;
        }
        self.state = Some(next);
        Some(RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        })
    }

    fn apply_config_changed(
        &mut self,
        ev: &crate::ride::std_agent::events::ConfigChangedEvent,
    ) -> Option<RowMove> {
        if ev.model.is_some() && self.config.model == ev.model && self.config.effort == ev.effort {
            return None;
        }
        self.config.model = ev.model.clone();
        self.config.effort = ev.effort.clone();
        Some(RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        })
    }

    fn apply_inbox_queued(
        &mut self,
        ev: &crate::ride::std_agent::events::InboxQueuedEvent,
    ) -> RowMove {
        let mut entry = ev.entry.clone();
        strip_blocks(&mut entry.content);
        if !entry.notification {
            self.recovery_count = 0;
            self.recovery_window_at = None;
        }
        self.inbox.push(entry);
        RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        }
    }

    fn apply_inbox_removed(&mut self, id: &str) -> Option<RowMove> {
        let pos = self.inbox.iter().position(|e| e.id == id)?;
        self.inbox.remove(pos);
        Some(RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        })
    }

    fn apply_draft_delta(&mut self, delta: &PromptDelta, seq: u64) -> Option<RowMove> {
        let at = self
            .records
            .iter()
            .rposition(|r| r.state == State::Writing && is_visible_row(r))?;
        let blocks = &mut self.records[at].prompt.content;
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
        let blocks = &mut self.records[at].prompt.content;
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

fn empty_prompt(role: Role) -> CorePrompt {
    CorePrompt {
        role,
        content: Vec::new(),
        extra_json: None,
    }
}

fn plain_record(
    id: String,
    created_at: String,
    prompt: CorePrompt,
    state: State,
    usage: Option<Usage>,
) -> Record {
    Record {
        id,
        parent_id: None,
        created_at,
        prompt,
        input_tokens: usage.and_then(|u| u.input_tokens),
        output_tokens: usage.and_then(|u| u.output_tokens),
        cache_read_tokens: usage.and_then(|u| u.cache_read_tokens),
        cache_write_tokens: usage.and_then(|u| u.cache_write_tokens),
        state,
        thinking_started_at: None,
        thinking_ended_at: None,
    }
}

pub fn is_visible_row(record: &Record) -> bool {
    record.prompt.role != Role::ToolResult
}

fn strip_record_images(record: &mut Record) {
    strip_blocks(&mut record.prompt.content);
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

    /// Daemon-side projection: mutates state, and
    /// broadcasts `(seq, event)` under the lock so subscribers preserve order.
    pub fn project(&self, event: AgentEvent) -> Option<(u64, RowMove, bool)> {
        let streaming = matches!(event, AgentEvent::DraftDelta(_) | AgentEvent::ToolOutput(_));
        let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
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
    use crate::ride::std_agent::events::{
        AssistantFinishedEvent, AssistantStartedEvent, CompactedEvent, DraftDeltaEvent,
        InboxQueuedEvent, InboxRemovedEvent, StatusChangedEvent, ToolFinishedEvent,
        ToolOutputEvent, ToolStartedEvent, UserPromptEvent,
    };
    use crate::ride::std_provider::types::{Thinking, ToolCall};

    #[test]
    fn user_and_assistant_domain_events_converge_across_stream() {
        let server = Conversation::new(ConversationData::new());
        let client = Conversation::new(ConversationData::new());
        let snap = server.read(|d| d.clone());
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

        // Finishing preserves `started_at` from `ToolStarted`.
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
            let ContentBlock::ToolResult(r1) = &d.records[1].prompt.content[0] else {
                panic!("expected tool result");
            };
            assert_eq!(r1.started_at.as_deref(), Some("2026-01-01T00:00:01Z"));
            assert_eq!(r1.ended_at.as_deref(), Some("2026-01-01T00:00:05Z"));
        });
    }

    #[test]
    fn context_messages_respect_settled_compaction_and_patch_round_trip() {
        let server = Conversation::new(ConversationData::new());
        let client = Conversation::new(ConversationData::new());
        client.apply_snapshot(server.read(|d| d.clone()));
        let (base_epoch, base_seq) = server.read(|d| (d.epoch.clone(), d.seq));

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
                let ids: Vec<_> = c.context_messages().into_iter().map(|m| m.id).collect();
                assert_eq!(ids, vec!["sum", "r3", "r4"]);
            });
        });
    }
}
