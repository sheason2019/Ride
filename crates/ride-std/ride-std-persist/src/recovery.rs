//! Boot-time recovery, crash repair, breaker throttling, and user-initiated
//! interruption over a conversation document.

use crate::channels::{
    AgentEvent, NoticeAppendedEvent, OwedToolResultsEvent, RecordCutEvent, RecoveryAction,
    RecoveryPromptEvent, StatusChangedEvent,
};
use crate::persist::needs_recovery_on_disk;
use crate::ride::std_agent::events::Status;
use crate::ride::std_persist::types::{BootstrapReply, State};
use crate::ride::std_provider::types::{ContentBlock, Role, ToolResult, ToolResultBlock};
use crate::store::HeldDoc;
use crate::types::Record;
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;

pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

pub const UNANSWERED: &str = "tool call did not return: the loop ended before it finished";
pub const RECOVERED_TOOL_NOTE: &str = "[daemon restarted while this tool was running; the tool was terminated mid-execution and its side effects may have partially or fully occurred — inspect current state before retrying]";
pub const RECOVERED_UNRUN_TOOL_NOTE: &str =
    "[daemon restarted before this tool ran; the tool did not execute]";
pub const RECOVERED_ANSWER_PROMPT: &str =
    "[daemon restarted while you were responding; please continue from where you left off]";

/// Scans `/bundle/agents/*/conversation/conversation.db` and returns every agent
/// id whose persisted state says a turn was in progress.
pub(crate) fn pending_recovery_agents() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(Path::new("/bundle/agents")) else {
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
                started_at: None,
                ended_at: None,
            });
        match tool_note {
            Some(note) => result.content.push(ToolResultBlock::Text(note.into())),
            None => result.content = vec![ToolResultBlock::Text(UNANSWERED.into())],
        }
        result.is_error = true;
        result.ended_at = Some(at.to_string());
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

fn owed_after_tool_results(records: &[Record], note: &str, at: &str) -> Option<Vec<ToolResult>> {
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
                started_at: None,
                ended_at: Some(at.to_string()),
            }),
            _ => None,
        })
        .collect();
    (!missing.is_empty()).then_some(missing)
}

fn append_owed(held: &HeldDoc, agent_id: &str, note: &str, at: &str) -> bool {
    let owed = held
        .conversation
        .read(|d| owed_after_tool_results(&d.context_slice(), note, at));
    let Some(results) = owed else {
        return false;
    };
    held.project(AgentEvent::OwedToolResults(OwedToolResultsEvent {
        agent_id: agent_id.to_string(),
        id: Uuid::now_v7().to_string(),
        created_at: at.to_string(),
        results,
    }))
    .is_some()
}

fn project_recovery_sync(
    held: &HeldDoc,
    agent_id: &str,
    now_secs: i64,
    at: &str,
    read_only: bool,
) -> (BootstrapReply, bool) {
    if read_only {
        return (snapshot_reply(held, RecoveryAction::None, None), false);
    }
    let at = at.to_string();
    let disk_state = held.conversation.read(|d| d.meta.state.clone());
    let Some(busy) = disk_state.filter(Status::is_busy) else {
        let mut mutated = false;
        let cut = held.conversation.read(|d| {
            cut_writing_event(agent_id, &d.context_slice(), Some(RECOVERED_TOOL_NOTE), &at)
        });
        if let Some((ev, _, _)) = cut {
            mutated |= held.project(ev).is_some();
            mutated |= append_owed(held, agent_id, UNANSWERED, &at);
            mutated |= held
                .project(AgentEvent::NoticeAppended(NoticeAppendedEvent {
                    agent_id: agent_id.to_string(),
                    id: Uuid::now_v7().to_string(),
                    kind: "interrupted".into(),
                    message: None,
                    created_at: at,
                }))
                .is_some();
        }
        return (snapshot_reply(held, RecoveryAction::None, None), mutated);
    };

    let allowed = held.mutate_dirty(|d| d.record_recovery_attempt(now_secs));
    if !allowed {
        let reason = breaker_reason();
        let cut = held.conversation.read(|d| {
            cut_writing_event(agent_id, &d.context_slice(), Some(RECOVERED_TOOL_NOTE), &at)
        });
        if let Some((ev, _, _)) = cut {
            held.project(ev);
        }
        append_owed(held, agent_id, UNANSWERED, &at);
        held.project(AgentEvent::NoticeAppended(NoticeAppendedEvent {
            agent_id: agent_id.to_string(),
            id: Uuid::now_v7().to_string(),
            kind: "failed".into(),
            message: Some(reason.clone()),
            created_at: at,
        }));
        held.project(AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: agent_id.to_string(),
            status: Status::Failed(reason.clone()),
            inbox_id: None,
        }));
        return (
            snapshot_reply(held, RecoveryAction::None, Some(Status::Failed(reason))),
            true,
        );
    }

    let was_compacting = matches!(busy, Status::Compacting);
    let cut = held
        .conversation
        .read(|d| cut_writing_event(agent_id, &d.context_slice(), Some(RECOVERED_TOOL_NOTE), &at));
    let action = match cut {
        None => {
            if was_compacting {
                RecoveryAction::ResumeCompacting
            } else if append_owed(held, agent_id, RECOVERED_UNRUN_TOOL_NOTE, &at) {
                RecoveryAction::ResumeAnswering
            } else {
                resume_over_last(held, agent_id, &at)
            }
        }
        Some((ev, role, is_compaction)) => {
            held.project(ev);
            if is_compaction {
                RecoveryAction::ResumeCompacting
            } else {
                match role {
                    Role::ToolResult => {
                        append_owed(held, agent_id, RECOVERED_UNRUN_TOOL_NOTE, &at);
                        RecoveryAction::ResumeAnswering
                    }
                    Role::Assistant => {
                        if !append_owed(held, agent_id, RECOVERED_UNRUN_TOOL_NOTE, &at)
                            && held
                                .conversation
                                .read(|d| last_readable_role(&d.context_slice()))
                                == Some(Role::Assistant)
                        {
                            held.project(AgentEvent::RecoveryPrompted(RecoveryPromptEvent {
                                agent_id: agent_id.to_string(),
                                id: Uuid::now_v7().to_string(),
                                created_at: at,
                                text: RECOVERED_ANSWER_PROMPT.to_string(),
                            }));
                        }
                        RecoveryAction::ResumeAnswering
                    }
                    _ => RecoveryAction::ResumeCompacting,
                }
            }
        }
    };

    if action == RecoveryAction::None {
        held.project(AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: agent_id.to_string(),
            status: Status::Idle,
            inbox_id: None,
        }));
        held.mutate_dirty(|d| d.reset_recovery());
    }
    (snapshot_reply(held, action, None), true)
}

fn resume_over_last(held: &HeldDoc, agent_id: &str, at: &str) -> RecoveryAction {
    match held
        .conversation
        .read(|d| last_readable_role(&d.context_slice()))
    {
        Some(Role::User | Role::ToolResult) => RecoveryAction::ResumeAnswering,
        Some(Role::Assistant) => {
            held.project(AgentEvent::RecoveryPrompted(RecoveryPromptEvent {
                agent_id: agent_id.to_string(),
                id: Uuid::now_v7().to_string(),
                created_at: at.to_string(),
                text: RECOVERED_ANSWER_PROMPT.to_string(),
            }));
            RecoveryAction::ResumeAnswering
        }
        _ => RecoveryAction::None,
    }
}

fn snapshot_reply(
    held: &HeldDoc,
    action: RecoveryAction,
    override_status: Option<Status>,
) -> BootstrapReply {
    held.conversation.read(|d| BootstrapReply {
        action,
        inbox: d.meta.inbox.clone(),
        status: override_status.or_else(|| d.meta.state.clone()),
        spent: d.meta.spent,
        last_active_at: d.last_created_at(),
    })
}

/// Inspects and repairs an agent conversation on boot/open, flushing any changes
/// to disk before returning the recovery plan and current inbox.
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

pub(crate) fn project_interrupt_sync(held: &HeldDoc, agent_id: &str, at: &str) {
    let cut = held
        .conversation
        .read(|d| cut_writing_event(agent_id, &d.context_slice(), None, at));
    if let Some((ev, _, _)) = cut {
        held.project(ev);
    }
    append_owed(held, agent_id, UNANSWERED, at);
    held.project(AgentEvent::NoticeAppended(NoticeAppendedEvent {
        agent_id: agent_id.to_string(),
        id: Uuid::now_v7().to_string(),
        kind: "interrupted".into(),
        message: None,
        created_at: at.to_string(),
    }));
    held.project(AgentEvent::StatusChanged(StatusChangedEvent {
        agent_id: agent_id.to_string(),
        status: Status::Interrupted,
        inbox_id: None,
    }));
}

/// Settles a user-cancelled turn: cuts any writing record (replacing running
/// tool output with [`UNANSWERED`]), appends owed tool results + interrupted
/// notice, marks `Status::Interrupted`, and flushes immediately.
pub(crate) async fn interrupt(held: &HeldDoc, agent_id: &str, at: &str) {
    project_interrupt_sync(held, agent_id, at);
    held.flush().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Conversation;
    use crate::ride::std_provider::types::{Prompt as CorePrompt, ToolCall};
    use crate::wire::SNAPSHOT_WINDOW;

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
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn doc_with(records: Vec<Record>, state: Option<Status>) -> HeldDoc {
        let conv = Conversation::new_empty();
        conv.mutate(|d| {
            let mut snap = d.snapshot_window(SNAPSHOT_WINDOW);
            snap.row_count = records.len() as u64;
            snap.records = records.into_iter().enumerate().collect();
            snap.state = state;
            d.replace_snapshot(snap);
        });
        HeldDoc::in_memory(conv)
    }

    fn tool_call_answer(id: &str, calls: &[&str], state: State) -> Record {
        let mut content = vec![ContentBlock::Text("running".into())];
        content.extend(calls.iter().map(|c| {
            ContentBlock::ToolCall(ToolCall {
                id: (*c).to_string(),
                name: "run".into(),
                input_json: "null".into(),
                display: None,
            })
        }));
        record(id, Role::Assistant, state, content)
    }

    fn tool_result(id: &str, call_id: &str, text: &str, state: State) -> Record {
        record(
            id,
            Role::ToolResult,
            state,
            vec![ContentBlock::ToolResult(ToolResult {
                tool_use_id: call_id.into(),
                name: "run".into(),
                content: vec![ToolResultBlock::Text(text.into())],
                is_error: false,
                started_at: None,
                ended_at: None,
            })],
        )
    }

    #[test]
    fn a_reader_repairs_nothing() {
        let held = doc_with(
            vec![
                record(
                    "u1",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("hi".into())],
                ),
                record(
                    "a1",
                    Role::Assistant,
                    State::Writing,
                    vec![ContentBlock::Text("half".into())],
                ),
            ],
            Some(Status::Answering),
        );
        let (reply, mutated) = project_recovery_sync(&held, "a", 100, "2026-01-01T00:00:00Z", true);
        assert!(!mutated);
        assert_eq!(reply.action, RecoveryAction::None);
        assert_eq!(
            held.conversation.read(|d| d.record_at(1).unwrap().state),
            State::Writing
        );
    }

    #[test]
    fn an_empty_busy_doc_resets_to_idle() {
        let held = doc_with(vec![], Some(Status::Answering));
        let (reply, mutated) =
            project_recovery_sync(&held, "a", 100, "2026-01-01T00:00:00Z", false);
        assert!(mutated);
        assert_eq!(reply.action, RecoveryAction::None);
        assert_eq!(
            held.conversation.read(|d| d.meta.state.clone()),
            Some(Status::Idle)
        );
    }

    #[test]
    fn a_writing_answer_is_cut_and_resumed() {
        let held = doc_with(
            vec![
                record(
                    "u1",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("work".into())],
                ),
                record(
                    "a1",
                    Role::Assistant,
                    State::Writing,
                    vec![ContentBlock::Text("half".into())],
                ),
            ],
            Some(Status::Answering),
        );
        let (reply, mutated) =
            project_recovery_sync(&held, "a", 100, "2026-01-01T00:00:00Z", false);
        assert!(mutated);
        assert_eq!(reply.action, RecoveryAction::ResumeAnswering);
        held.conversation.read(|d| {
            assert_eq!(d.record_at(1).unwrap().state, State::Cut);
            assert_eq!(d.row_count(), 3);
            assert_eq!(d.record_at(2).unwrap().prompt.role, Role::User);
        });
    }

    #[test]
    fn a_tool_cut_keeps_output_and_answers_owed_calls() {
        let held = doc_with(
            vec![
                record(
                    "u1",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("work".into())],
                ),
                tool_call_answer("a1", &["a", "b"], State::Done),
                tool_result("t1", "a", "half", State::Writing),
            ],
            Some(Status::Answering),
        );
        let (reply, _) = project_recovery_sync(&held, "a", 100, "2026-01-01T00:00:00Z", false);
        assert_eq!(reply.action, RecoveryAction::ResumeAnswering);
        held.conversation.read(|d| {
            let r2 = d.record_at(2).unwrap();
            assert_eq!(r2.state, State::Cut);
            let ContentBlock::ToolResult(tr) = &r2.prompt.content[0] else {
                panic!("tool result");
            };
            assert_eq!(tr.content.len(), 2);
            let r3 = d.record_at(3).unwrap();
            let ContentBlock::ToolResult(owed) = &r3.prompt.content[0] else {
                panic!("owed result");
            };
            assert_eq!(owed.tool_use_id, "b");
        });
    }

    #[test]
    fn a_breaker_tripping_notes_failure_without_resuming() {
        let held = doc_with(
            vec![
                record(
                    "u1",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("work".into())],
                ),
                tool_call_answer("a1", &["a"], State::Done),
                tool_result("t1", "a", "half output", State::Writing),
            ],
            Some(Status::Answering),
        );
        held.conversation.mutate(|d| {
            d.meta.recovery_count = RECOVERY_MAX_ATTEMPTS;
            d.meta.recovery_window_at = Some(100);
        });
        let (reply, mutated) =
            project_recovery_sync(&held, "a", 110, "2026-01-01T00:00:00Z", false);
        assert!(mutated);
        assert_eq!(reply.action, RecoveryAction::None);
        assert!(matches!(reply.status, Some(Status::Failed(_))));
        held.conversation.read(|d| {
            assert_eq!(d.record_at(2).unwrap().state, State::Cut);
            let last = d.record_at(d.row_count() - 1).unwrap();
            assert!(last.is_notice());
            assert_eq!(last.extra_value()["notice"], serde_json::json!("failed"));
        });
    }

    #[test]
    fn compaction_left_writing_resumes_compacting() {
        let mut comp = record(
            "c1",
            Role::User,
            State::Writing,
            vec![ContentBlock::Text("half".into())],
        );
        comp.prompt.extra_json = Some(r#"{"kind":"compaction"}"#.into());
        let held = doc_with(
            vec![
                record(
                    "u1",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("work".into())],
                ),
                comp,
            ],
            Some(Status::Compacting),
        );
        let (reply, _) = project_recovery_sync(&held, "a", 100, "2026-01-01T00:00:00Z", false);
        assert_eq!(reply.action, RecoveryAction::ResumeCompacting);
        assert_eq!(
            held.conversation.read(|d| d.record_at(1).unwrap().state),
            State::Cut
        );
    }

    #[test]
    fn user_interrupt_replaces_running_tool_output_and_marks_interrupted() {
        let held = doc_with(
            vec![
                record(
                    "u1",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("work".into())],
                ),
                tool_call_answer("a1", &["a", "b"], State::Done),
                tool_result("t1", "a", "half output", State::Writing),
            ],
            Some(Status::Answering),
        );
        project_interrupt_sync(&held, "a", "2026-01-01T00:00:01Z");
        held.conversation.read(|d| {
            assert_eq!(d.meta.state, Some(Status::Interrupted));
            let r2 = d.record_at(2).unwrap();
            assert_eq!(r2.state, State::Cut);
            let ContentBlock::ToolResult(tr) = &r2.prompt.content[0] else {
                panic!("tool result");
            };
            assert_eq!(tr.content, vec![ToolResultBlock::Text(UNANSWERED.into())]);
            assert_eq!(d.record_at(3).unwrap().prompt.role, Role::ToolResult);
            assert!(d.record_at(4).unwrap().is_notice());
        });
    }
}
