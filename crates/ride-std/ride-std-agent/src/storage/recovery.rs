//! Boot-time recovery, crash repair, breaker throttling, and user-initiated interruption.

use super::persist::needs_recovery_on_disk;
use super::store::HeldDoc;
use super::types::{
    AgentEvent, NoticeAppendedEvent, OwedToolResultsEvent, Record, RecordCutEvent,
    RecoveryPromptEvent, State, Status, StatusChangedEvent, status_is_busy,
};
use crate::contract::{ContentBlock, Role, ToolResult, ToolResultBlock};
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;

pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

pub const UNANSWERED: &str = "tool call did not return: the loop ended before it finished";
pub const RECOVERED_TOOL_NOTE: &str = "[central restarted while this tool was running; the tool was terminated mid-execution and its side effects may have partially or fully occurred — inspect current state before retrying]";
pub const RECOVERED_UNRUN_TOOL_NOTE: &str =
    "[central restarted before this tool ran; the tool did not execute]";
pub const RECOVERED_ANSWER_PROMPT: &str =
    "[central restarted while you were responding; please continue from where you left off]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryAction {
    None,
    ResumeAnswering,
    ResumeCompacting,
}

#[derive(Debug, Clone)]
pub(crate) struct BootstrapReply {
    pub action: RecoveryAction,
    pub context: Option<crate::contract::Usage>,
    pub events: Vec<AgentEvent>,
}

pub(crate) fn pending_recovery_agents() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(Path::new("/module/agents")) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && needs_recovery_on_disk(&path)
            && let Some(id) = entry.file_name().to_str()
        {
            ids.push(id.to_string());
        }
    }
    ids.sort();
    ids
}

pub(crate) fn breaker_reason() -> String {
    format!(
        "auto-recovery paused after {} restarts within {} minutes",
        RECOVERY_MAX_ATTEMPTS,
        RECOVERY_WINDOW_SECS / 60
    )
}

fn is_readable(rec: &Record) -> bool {
    if rec.is_compaction() {
        rec.state == State::Done
    } else if rec.is_notice() {
        false
    } else {
        !rec.prompt.content.is_empty()
    }
}

fn last_readable_role(records: &[Record]) -> Option<Role> {
    let rec = records.iter().rev().find(|r| is_readable(r))?;
    (!rec.is_compaction() && !rec.is_notice()).then_some(rec.prompt.role)
}

fn cut_writing_event(
    agent_id: &str,
    records: &[Record],
    tool_note: Option<&str>,
    at: &str,
) -> Option<(AgentEvent, Role, bool)> {
    let writing = records.iter().rev().find(|r| r.state == State::Writing)?;
    let is_compaction = writing.is_compaction();
    let role = writing.prompt.role;
    let content = if role == Role::ToolResult && !is_compaction {
        let mut result = writing
            .prompt
            .content
            .iter()
            .find_map(|b| match b {
                ContentBlock::ToolResult(tr) => Some(tr.clone()),
                _ => None,
            })
            .unwrap_or_else(|| ToolResult {
                tool_use_id: String::new(),
                name: String::new(),
                content: Vec::new(),
                is_error: true,
            });
        match tool_note {
            Some(note) => result.content.push(ToolResultBlock::Text(note.into())),
            None => result.content = vec![ToolResultBlock::Text(UNANSWERED.into())],
        }
        result.is_error = true;
        Some(vec![ContentBlock::ToolResult(result)])
    } else {
        None
    };
    Some((
        AgentEvent::RecordCut(RecordCutEvent {
            agent_id: agent_id.to_string(),
            id: writing.id.clone(),
            content,
            ended_at: at.to_string(),
        }),
        role,
        is_compaction,
    ))
}

fn owed_after_tool_results(records: &[Record], note: &str) -> Option<Vec<ToolResult>> {
    let mut answered: HashSet<String> = HashSet::new();
    let mut asked: Option<&Record> = None;
    for rec in records.iter().rev() {
        if rec.is_compaction() && rec.state == State::Done {
            break;
        }
        if !is_readable(rec) || rec.is_compaction() || rec.is_notice() {
            continue;
        }
        if rec.prompt.role != Role::ToolResult {
            asked = Some(rec);
            break;
        }
        for block in &rec.prompt.content {
            if let ContentBlock::ToolResult(tr) = block {
                answered.insert(tr.tool_use_id.clone());
            }
        }
    }
    let asked = asked.filter(|r| r.prompt.role == Role::Assistant)?;
    let missing: Vec<ToolResult> = asked
        .prompt
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolCall(call) if !answered.contains(&call.id) => Some(ToolResult {
                tool_use_id: call.id.clone(),
                name: call.name.clone(),
                content: vec![ToolResultBlock::Text(note.into())],
                is_error: true,
            }),
            _ => None,
        })
        .collect();
    (!missing.is_empty()).then_some(missing)
}

fn emit_tracked(held: &HeldDoc, events: &mut Vec<AgentEvent>, event: AgentEvent) -> bool {
    let applied = held.project(event.clone());
    if applied {
        events.push(event);
    }
    applied
}

fn append_owed_tracked(
    held: &HeldDoc,
    events: &mut Vec<AgentEvent>,
    agent_id: &str,
    note: &str,
    at: &str,
) -> bool {
    let owed = held
        .conversation
        .read(|d| owed_after_tool_results(&d.context_slice(), note));
    let Some(results) = owed else {
        return false;
    };
    emit_tracked(
        held,
        events,
        AgentEvent::OwedToolResults(OwedToolResultsEvent {
            agent_id: agent_id.to_string(),
            id: Uuid::now_v7().to_string(),
            created_at: at.to_string(),
            results,
        }),
    )
}

fn project_recovery_sync(
    held: &HeldDoc,
    agent_id: &str,
    now_secs: i64,
    at: &str,
    read_only: bool,
) -> (BootstrapReply, bool) {
    if read_only {
        return (
            snapshot_reply(held, RecoveryAction::None, Vec::new()),
            false,
        );
    }
    let at = at.to_string();
    let mut events = Vec::new();
    let disk_state = held.conversation.read(|d| d.meta.state.clone());
    let Some(busy) = disk_state.filter(status_is_busy) else {
        let mut mutated = false;
        let cut = held.conversation.read(|d| {
            cut_writing_event(agent_id, &d.context_slice(), Some(RECOVERED_TOOL_NOTE), &at)
        });
        if let Some((ev, _, _)) = cut {
            mutated |= emit_tracked(held, &mut events, ev);
            mutated |= append_owed_tracked(held, &mut events, agent_id, UNANSWERED, &at);
            mutated |= emit_tracked(
                held,
                &mut events,
                AgentEvent::NoticeAppended(NoticeAppendedEvent {
                    agent_id: agent_id.to_string(),
                    id: Uuid::now_v7().to_string(),
                    kind: "interrupted".into(),
                    message: None,
                    created_at: at,
                }),
            );
        }
        return (snapshot_reply(held, RecoveryAction::None, events), mutated);
    };

    let allowed = held.mutate_dirty(|d| d.record_recovery_attempt(now_secs));
    if !allowed {
        let reason = breaker_reason();
        let cut = held.conversation.read(|d| {
            cut_writing_event(agent_id, &d.context_slice(), Some(RECOVERED_TOOL_NOTE), &at)
        });
        if let Some((ev, _, _)) = cut {
            emit_tracked(held, &mut events, ev);
        }
        append_owed_tracked(held, &mut events, agent_id, UNANSWERED, &at);
        emit_tracked(
            held,
            &mut events,
            AgentEvent::NoticeAppended(NoticeAppendedEvent {
                agent_id: agent_id.to_string(),
                id: Uuid::now_v7().to_string(),
                kind: "failed".into(),
                message: Some(reason.clone()),
                created_at: at,
            }),
        );
        emit_tracked(
            held,
            &mut events,
            AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent_id.to_string(),
                status: Status::Failed(reason.clone()),
                inbox_id: None,
            }),
        );
        return (snapshot_reply(held, RecoveryAction::None, events), true);
    }

    let was_compacting = matches!(busy, Status::Compacting);
    let cut = held
        .conversation
        .read(|d| cut_writing_event(agent_id, &d.context_slice(), Some(RECOVERED_TOOL_NOTE), &at));
    let action = match cut {
        None => {
            if was_compacting {
                RecoveryAction::ResumeCompacting
            } else if append_owed_tracked(
                held,
                &mut events,
                agent_id,
                RECOVERED_UNRUN_TOOL_NOTE,
                &at,
            ) {
                RecoveryAction::ResumeAnswering
            } else {
                resume_over_last(held, &mut events, agent_id, &at)
            }
        }
        Some((ev, role, is_compaction)) => {
            emit_tracked(held, &mut events, ev);
            if is_compaction {
                RecoveryAction::ResumeCompacting
            } else {
                match role {
                    Role::ToolResult => {
                        append_owed_tracked(
                            held,
                            &mut events,
                            agent_id,
                            RECOVERED_UNRUN_TOOL_NOTE,
                            &at,
                        );
                        RecoveryAction::ResumeAnswering
                    }
                    Role::Assistant => {
                        if !append_owed_tracked(
                            held,
                            &mut events,
                            agent_id,
                            RECOVERED_UNRUN_TOOL_NOTE,
                            &at,
                        ) && held
                            .conversation
                            .read(|d| last_readable_role(&d.context_slice()))
                            == Some(Role::Assistant)
                        {
                            emit_tracked(
                                held,
                                &mut events,
                                AgentEvent::RecoveryPrompted(RecoveryPromptEvent {
                                    agent_id: agent_id.to_string(),
                                    id: Uuid::now_v7().to_string(),
                                    created_at: at,
                                    text: RECOVERED_ANSWER_PROMPT.to_string(),
                                }),
                            );
                        }
                        RecoveryAction::ResumeAnswering
                    }
                    _ => RecoveryAction::ResumeCompacting,
                }
            }
        }
    };

    if action == RecoveryAction::None {
        emit_tracked(
            held,
            &mut events,
            AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent_id.to_string(),
                status: Status::Idle,
                inbox_id: None,
            }),
        );
        held.mutate_dirty(|d| d.reset_recovery());
    }
    (snapshot_reply(held, action, events), true)
}

fn resume_over_last(
    held: &HeldDoc,
    events: &mut Vec<AgentEvent>,
    agent_id: &str,
    at: &str,
) -> RecoveryAction {
    match held
        .conversation
        .read(|d| last_readable_role(&d.context_slice()))
    {
        Some(Role::User | Role::ToolResult) => RecoveryAction::ResumeAnswering,
        Some(Role::Assistant) => {
            emit_tracked(
                held,
                events,
                AgentEvent::RecoveryPrompted(RecoveryPromptEvent {
                    agent_id: agent_id.to_string(),
                    id: Uuid::now_v7().to_string(),
                    created_at: at.to_string(),
                    text: RECOVERED_ANSWER_PROMPT.to_string(),
                }),
            );
            RecoveryAction::ResumeAnswering
        }
        _ => RecoveryAction::None,
    }
}

fn snapshot_reply(
    held: &HeldDoc,
    action: RecoveryAction,
    events: Vec<AgentEvent>,
) -> BootstrapReply {
    held.conversation.read(|d| BootstrapReply {
        action,
        context: d.last_assistant_usage(),
        events,
    })
}

pub(crate) async fn bootstrap(
    held: &HeldDoc,
    agent_id: &str,
    now_secs: i64,
    at: &str,
    read_only: bool,
) -> BootstrapReply {
    let (reply, mutated) = project_recovery_sync(held, agent_id, now_secs, at, read_only);
    if mutated {
        held.flush().await;
    }
    reply
}

pub(crate) async fn interrupt(held: &HeldDoc, agent_id: &str, at: &str) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let cut = held
        .conversation
        .read(|d| cut_writing_event(agent_id, &d.context_slice(), None, at));
    if let Some((ev, _, _)) = cut {
        emit_tracked(held, &mut events, ev);
    }
    append_owed_tracked(held, &mut events, agent_id, UNANSWERED, at);
    emit_tracked(
        held,
        &mut events,
        AgentEvent::NoticeAppended(NoticeAppendedEvent {
            agent_id: agent_id.to_string(),
            id: Uuid::now_v7().to_string(),
            kind: "interrupted".into(),
            message: None,
            created_at: at.to_string(),
        }),
    );
    emit_tracked(
        held,
        &mut events,
        AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: agent_id.to_string(),
            status: Status::Interrupted,
            inbox_id: None,
        }),
    );
    held.flush().await;
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{Prompt as CorePrompt, ToolCall};
    use crate::storage::conversation::Conversation;

    fn record(id: &str, role: Role, state: State, content: Vec<ContentBlock>) -> Record {
        Record {
            id: id.to_string(),
            parent_id: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            prompt: CorePrompt {
                role,
                content,
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state,
            thinking_ended: None,
        }
    }

    #[test]
    fn interrupted_tool_appends_unanswered_and_cuts_record() {
        let conv = Conversation::new_empty();
        conv.mutate(|d| {
            d.meta.state = Some(Status::Answering);
            d.push_record(
                record(
                    "a1",
                    Role::Assistant,
                    State::Done,
                    vec![ContentBlock::ToolCall(ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        input_json: "{}".into(),
                        display: None,
                    })],
                ),
                1,
            );
            d.push_record(
                record(
                    "t1",
                    Role::ToolResult,
                    State::Writing,
                    vec![ContentBlock::ToolResult(ToolResult {
                        tool_use_id: "c1".into(),
                        name: "bash".into(),
                        content: Vec::new(),
                        is_error: false,
                    })],
                ),
                2,
            );
        });
        let held = HeldDoc::in_memory(conv);
        let emitted =
            futures::executor::block_on(interrupt(&held, "agent", "2026-01-01T00:01:00Z"));
        assert!(!emitted.is_empty());
        held.conversation.read(|d| {
            assert_eq!(d.meta.state, Some(Status::Interrupted));
            assert_eq!(d.record_at(1).unwrap().state, State::Cut);
            assert!(d.record_at(2).unwrap().is_notice());
        });
    }

    #[test]
    fn last_assistant_usage_stops_at_dirty_compaction_boundary() {
        let conv = Conversation::new_empty();
        conv.mutate(|d| {
            let mut assistant = record(
                "a1",
                Role::Assistant,
                State::Done,
                vec![ContentBlock::Text("hello".into())],
            );
            assistant.input_tokens = Some(100);
            assistant.output_tokens = Some(20);
            d.push_record(assistant, 1);
            assert_eq!(
                d.last_assistant_usage().and_then(|u| u.input_tokens),
                Some(100)
            );

            let mut compaction = record(
                "c1",
                Role::System,
                State::Done,
                vec![ContentBlock::Text("summary".into())],
            );
            compaction.prompt.extra_json = Some(r#"{"kind":"compaction"}"#.into());
            d.push_record(compaction, 2);
            assert_eq!(d.last_assistant_usage(), None);
        });
    }
}
