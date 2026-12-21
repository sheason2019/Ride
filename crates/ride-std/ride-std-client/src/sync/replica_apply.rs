//! Event-projection methods for `ReplicaState`, separated from lifecycle and
//! flush scheduling in `replica.rs`.

use super::replica::ReplicaState;
use super::{PersistStatus, Record, RowMove, State};
use crate::ride::std_agent::events::AgentEvent;
use crate::ride::std_provider::types::{
    ContentBlock, Prompt, PromptDelta, Role, ToolResult, ToolResultBlock, Usage,
};
use serde_json::{Map, Value};

impl ReplicaState {
    pub(crate) fn apply_event(&mut self, seq: u64, event: &AgentEvent) -> Option<RowMove> {
        let mv = match event {
            AgentEvent::UserPrompt(ev) => self.on_user_prompt(ev),
            AgentEvent::AssistantStarted(ev) => self.append_row(make_rec(
                ev.id.clone(),
                ev.created_at.clone(),
                Prompt {
                    role: Role::Assistant,
                    content: Vec::new(),
                    extra_json: None,
                },
                State::Writing,
                None,
            )),
            AgentEvent::DraftDelta(ev) => self.on_draft_delta(&ev.delta)?,
            AgentEvent::ThinkingMarked(ev) => self.on_thinking_marked(ev.ended)?,
            AgentEvent::AssistantFinished(ev) => self.on_assistant_finished(ev)?,
            AgentEvent::ToolStarted(ev) => self.on_tool_started(ev),
            AgentEvent::ToolOutput(ev) => self.on_tool_output(&ev.call_id, &ev.chunk)?,
            AgentEvent::ToolFinished(ev) => self.on_tool_finished(ev)?,
            AgentEvent::Compacted(ev) => self.on_compacted(ev),
            AgentEvent::NoticeAppended(ev) => self.on_notice(ev),
            AgentEvent::RecordCut(ev) => self.on_record_cut(ev)?,
            AgentEvent::OwedToolResults(ev) => self.append_row(make_rec(
                ev.id.clone(),
                ev.created_at.clone(),
                Prompt {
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
            )),
            AgentEvent::RecoveryPrompted(ev) => self.append_row(make_rec(
                ev.id.clone(),
                ev.created_at.clone(),
                Prompt {
                    role: Role::User,
                    content: vec![ContentBlock::Text(ev.text.clone())],
                    extra_json: None,
                },
                State::Done,
                None,
            )),
            AgentEvent::StatusChanged(ev) => self.on_status_changed(&ev.status)?,
            AgentEvent::InboxQueued(ev) => {
                self.meta.inbox.push(ev.entry.clone());
                self.dirty_meta = true;
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::InboxRemoved(ev) => {
                let pos = self.meta.inbox.iter().position(|e| e.id == ev.id)?;
                self.meta.inbox.remove(pos);
                self.dirty_meta = true;
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::AgentCreated(_)
            | AgentEvent::AgentDeleted(_)
            | AgentEvent::TurnDetached(_) => return None,
        };
        if seq > self.meta.seq {
            self.meta.seq = seq;
            self.dirty_meta = true;
        }
        Some(mv)
    }

    fn on_user_prompt(&mut self, ev: &crate::ride::std_agent::events::UserPromptEvent) -> RowMove {
        if let Some(inbox_id) = &ev.inbox_id {
            self.meta.inbox.retain(|e| e.id != *inbox_id);
        }
        self.meta.state = Some(PersistStatus::Answering);
        self.dirty_meta = true;
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            ev.prompt.clone(),
            State::Done,
            None,
        ))
    }

    fn on_draft_delta(&mut self, delta: &PromptDelta) -> Option<RowMove> {
        let (idx, mut rec) = self.find_writing_row(false, None)?;
        apply_delta(&mut rec.prompt.content, delta)?;
        self.dirty_rows.insert(idx, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn on_thinking_marked(&mut self, ended: bool) -> Option<RowMove> {
        let (idx, mut rec) = self.find_writing_row(false, None)?;
        rec.thinking_ended = ended.then_some(true);
        self.dirty_rows.insert(idx, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn on_assistant_finished(
        &mut self,
        ev: &crate::ride::std_agent::events::AssistantFinishedEvent,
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
        rec.thinking_ended = None;
        if ev.extra_json.is_some() {
            rec.prompt.extra_json = ev.extra_json.clone();
        }
        self.dirty_rows.insert(at as u64, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn on_tool_started(
        &mut self,
        ev: &crate::ride::std_agent::events::ToolStartedEvent,
    ) -> RowMove {
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            Prompt {
                role: Role::ToolResult,
                content: vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: ev.call_id.clone(),
                    name: ev.name.clone(),
                    content: Vec::new(),
                    is_error: false,
                })],
                extra_json: None,
            },
            State::Writing,
            None,
        ))
    }

    fn on_tool_output(&mut self, call_id: &str, chunk: &str) -> Option<RowMove> {
        if chunk.is_empty() {
            return None;
        }
        let (idx, mut rec) = self.find_writing_row(true, Some(call_id))?;
        let Some(ContentBlock::ToolResult(tr)) = rec.prompt.content.first_mut() else {
            return None;
        };
        match tr.content.last_mut() {
            Some(ToolResultBlock::Text(text)) => text.push_str(chunk),
            _ => tr.content.push(ToolResultBlock::Text(chunk.to_string())),
        }
        self.dirty_rows.insert(idx, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn on_tool_finished(
        &mut self,
        ev: &crate::ride::std_agent::events::ToolFinishedEvent,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let mut rec = self.record_at(at)?;
        rec.prompt.content = vec![ContentBlock::ToolResult(ToolResult {
            tool_use_id: ev.call_id.clone(),
            name: ev.name.clone(),
            content: ev.content.clone(),
            is_error: ev.is_error,
        })];
        rec.state = State::Done;
        self.dirty_rows.insert(at as u64, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn on_compacted(&mut self, ev: &crate::ride::std_agent::events::CompactedEvent) -> RowMove {
        let mut extra = Map::new();
        extra.insert("kind".into(), Value::String("compaction".into()));
        if let Some(id) = &ev.kept_from {
            extra.insert("kept_from".into(), Value::String(id.clone()));
        }
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            Prompt {
                role: Role::User,
                content: ev.content.clone(),
                extra_json: Some(Value::Object(extra).to_string()),
            },
            State::Done,
            ev.usage,
        ))
    }

    fn on_notice(&mut self, ev: &crate::ride::std_agent::events::NoticeAppendedEvent) -> RowMove {
        let extra = serde_json::json!({ "kind": "notice", "notice": ev.kind });
        let content = ev
            .message
            .clone()
            .into_iter()
            .map(ContentBlock::Text)
            .collect();
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            Prompt {
                role: Role::System,
                content,
                extra_json: Some(extra.to_string()),
            },
            State::Done,
            None,
        ))
    }

    fn on_record_cut(
        &mut self,
        ev: &crate::ride::std_agent::events::RecordCutEvent,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let mut rec = self.record_at(at)?;
        if let Some(content) = &ev.content {
            rec.prompt.content = content.clone();
        }
        rec.thinking_ended = None;
        rec.state = State::Cut;
        self.dirty_rows.insert(at as u64, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn on_status_changed(&mut self, status: &PersistStatus) -> Option<RowMove> {
        let next = match status {
            PersistStatus::Failed(_) => PersistStatus::Interrupted,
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
}

fn make_rec(
    id: String,
    created_at: String,
    prompt: Prompt,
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
        thinking_ended: None,
    }
}

fn apply_delta(blocks: &mut Vec<ContentBlock>, delta: &PromptDelta) -> Option<()> {
    match delta {
        PromptDelta::Text(more) => match blocks.last_mut() {
            Some(ContentBlock::Text(t)) => t.push_str(more),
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
        PromptDelta::ToolCallStop(call) => blocks.push(ContentBlock::ToolCall(call.clone())),
        PromptDelta::ToolCallStart(_) | PromptDelta::Usage(_) | PromptDelta::Finish(_) => {
            return None;
        }
    }
    Some(())
}
