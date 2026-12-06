//! Event projection onto `ConversationStore`: user/assistant turns,
//! streaming deltas, tool execution, compactions, notices, cuts, and inbox.

use crate::channels::{AgentEvent, NoticeAppendedEvent, RecordCutEvent};
use crate::conversation::{ConversationStore, is_visible_row};
use crate::db::SqlVal;
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Prompt as CorePrompt, PromptDelta, Role, ToolResult,
    ToolResultBlock, Usage,
};
use crate::types::{Record, RowMove, State, Status};
use serde_json::{Map, Value};

impl ConversationStore {
    pub(crate) fn push_record(&mut self, mut entry: Record, seq: u64) -> RowMove {
        if entry.parent_id.is_none() {
            entry.parent_id = self.last_id();
        }
        strip_record_images(&mut entry);
        if entry.state != State::Writing
            && let Some(usage) = entry.usage()
        {
            self.add_spent(usage);
        }
        let at_u64 = self.meta.row_count;
        let at = usize::try_from(at_u64).unwrap_or(0);
        self.meta.row_count = at_u64 + 1;
        self.dirty_meta = true;
        self.dirty_records.insert(at_u64, (seq, entry));
        let owner = self.owner_row(at);
        let changed = if owner < at {
            vec![owner, at]
        } else {
            vec![at]
        };
        RowMove::Rows {
            listing: Some(self.row_count()),
            changed,
        }
    }

    fn find_writing_visible(&self) -> Option<(u64, Record)> {
        if let Some((&idx, (_, rec))) = self
            .dirty_records
            .iter()
            .rev()
            .find(|(_, (_, r))| r.state == State::Writing && is_visible_row(r))
        {
            return Some((idx, rec.clone()));
        }
        if self.pending_replace_all {
            return None;
        }
        let (rows, _) = self
            .conn
            .execute(
                "SELECT idx, payload FROM records WHERE state = 1 AND role != 2 ORDER BY idx DESC LIMIT 1",
                &[],
            )
            .ok()?;
        let row = rows.first()?;
        let idx = u64::try_from(row.first()?.as_i64()?).ok()?;
        if !self.visible_in_db(idx) || self.dirty_records.contains_key(&idx) {
            return None;
        }
        let rec: Record = serde_json::from_str(row.get(1)?.as_text()?).ok()?;
        Some((idx, rec))
    }

    fn find_writing_tool(&self, call_id: &str) -> Option<(u64, Record)> {
        let matches_call = |r: &Record| {
            r.state == State::Writing
                && matches!(
                    r.content().first(),
                    Some(ContentBlock::ToolResult(tr)) if tr.tool_use_id == call_id
                )
        };
        if let Some((&idx, (_, rec))) = self
            .dirty_records
            .iter()
            .rev()
            .find(|(_, (_, r))| matches_call(r))
        {
            return Some((idx, rec.clone()));
        }
        if self.pending_replace_all {
            return None;
        }
        let (rows, _) = self
            .conn
            .execute(
                "SELECT idx, payload FROM records WHERE state = 1 AND role = 2 ORDER BY idx DESC LIMIT 32",
                &[],
            )
            .ok()?;
        for row in rows {
            let Some(idx) = row
                .first()
                .and_then(SqlVal::as_i64)
                .and_then(|v| u64::try_from(v).ok())
            else {
                continue;
            };
            if !self.visible_in_db(idx) || self.dirty_records.contains_key(&idx) {
                continue;
            }
            if let Some(raw) = row.get(1).and_then(SqlVal::as_text)
                && let Ok(rec) = serde_json::from_str::<Record>(raw)
                && matches_call(&rec)
            {
                return Some((idx, rec));
            }
        }
        None
    }

    /// Projects one domain event onto this conversation state. Returns the
    /// resulting row movement when the state changed.
    pub fn apply_event(
        &mut self,
        event: &AgentEvent,
        explicit_seq: Option<u64>,
    ) -> Option<RowMove> {
        self.ensure_invariants();
        let seq = explicit_seq.unwrap_or_else(|| self.meta.seq + 1);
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
            AgentEvent::InboxQueued(ev) => self.apply_inbox_queued(ev),
            AgentEvent::InboxRemoved(ev) => self.apply_inbox_removed(&ev.id)?,
            AgentEvent::AgentDeleted(_) | AgentEvent::TurnDetached(_) => return None,
        };
        if seq > self.meta.seq {
            self.meta.seq = seq;
            self.dirty_meta = true;
        }
        Some(mv)
    }

    fn apply_user_prompt(
        &mut self,
        ev: &crate::ride::std_agent::events::UserPromptEvent,
        seq: u64,
    ) -> RowMove {
        if let Some(inbox_id) = &ev.inbox_id
            && let Some(pos) = self.meta.inbox.iter().position(|e| e.id == *inbox_id)
        {
            self.meta.inbox.remove(pos);
        }
        self.meta.recovery_count = 0;
        self.meta.recovery_window_at = None;
        self.meta.state = Some(Status::Answering);
        self.dirty_meta = true;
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
        let mut rec = self.record_at(at)?;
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
        strip_record_images(&mut rec);
        self.dirty_records.insert(at as u64, (seq, rec));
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
        let mut rec = self.record_at(at)?;
        let started_at = match rec.prompt.content.first() {
            Some(ContentBlock::ToolResult(kept)) => kept.started_at.clone(),
            _ => Some(rec.created_at.clone()),
        };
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
        strip_record_images(&mut rec);
        self.dirty_records.insert(at as u64, (seq, rec));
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
        let mut rec = self.record_at(at)?;
        if let Some(content) = &ev.content {
            rec.prompt.content = content.clone();
        }
        if rec.thinking_started_at.is_some() && rec.thinking_ended_at.is_none() {
            rec.thinking_ended_at = Some(ev.ended_at.clone());
        }
        rec.state = State::Cut;
        strip_record_images(&mut rec);
        self.dirty_records.insert(at as u64, (seq, rec));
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
        if self.meta.state.as_ref() == Some(&next) {
            return None;
        }
        self.meta.state = Some(next);
        self.dirty_meta = true;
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
            self.meta.recovery_count = 0;
            self.meta.recovery_window_at = None;
        }
        self.meta.inbox.push(entry);
        self.dirty_meta = true;
        RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        }
    }

    fn apply_inbox_removed(&mut self, id: &str) -> Option<RowMove> {
        let pos = self.meta.inbox.iter().position(|e| e.id == id)?;
        self.meta.inbox.remove(pos);
        self.dirty_meta = true;
        Some(RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        })
    }

    fn apply_draft_delta(&mut self, delta: &PromptDelta, seq: u64) -> Option<RowMove> {
        let (idx, mut rec) = self.find_writing_visible()?;
        let blocks = &mut rec.prompt.content;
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
            PromptDelta::ToolCallStart(_) | PromptDelta::Usage(_) | PromptDelta::Finish(_) => {
                return None;
            }
        }
        self.dirty_records.insert(idx, (seq, rec));
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn apply_tool_output(&mut self, call_id: &str, chunk: &str, seq: u64) -> Option<RowMove> {
        if chunk.is_empty() {
            return None;
        }
        let (idx, mut rec) = self.find_writing_tool(call_id)?;
        let Some(ContentBlock::ToolResult(tr)) = rec.prompt.content.first_mut() else {
            return None;
        };
        match tr.content.last_mut() {
            Some(ToolResultBlock::Text(text)) => text.push_str(chunk),
            _ => tr.content.push(ToolResultBlock::Text(chunk.to_string())),
        }
        self.dirty_records.insert(idx, (seq, rec));
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn apply_thinking_marked(
        &mut self,
        started_at: Option<&str>,
        ended_at: Option<&str>,
        seq: u64,
    ) -> Option<RowMove> {
        let (idx, mut rec) = self.find_writing_visible()?;
        let mut changed = false;
        if let Some(at_ts) = started_at
            && rec.thinking_started_at.as_deref() != Some(at_ts)
        {
            rec.thinking_started_at = Some(at_ts.to_string());
            changed = true;
        }
        if let Some(at_ts) = ended_at
            && rec.thinking_ended_at.as_deref() != Some(at_ts)
        {
            rec.thinking_ended_at = Some(at_ts.to_string());
            changed = true;
        }
        if !changed {
            return None;
        }
        self.dirty_records.insert(idx, (seq, rec));
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }
}

fn empty_prompt(role: Role) -> CorePrompt {
    CorePrompt {
        role,
        content: Vec::new(),
        extra_json: None,
    }
}

pub fn plain_record(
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
