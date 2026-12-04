//! One conversation's local session: the queue of turns, the repair of a turn
//! cut off, and the run it is driving. The history is the `ride-std-persist`
//! document; this type is the only owner of it.
//!
//! The repair itself is a pure function over the entries a boot reads — what to
//! settle, what to append, which turn to resume — and the session is the part
//! that writes it. Keeping the two apart is what makes a crash story testable
//! without a document.

use super::{LiveContext, LiveStatus};
use crate::doc::engine;
use crate::engine::{
    AgentError, Ask, Body, BootMode, Entry, Notice, Queued, RecoveryAction, Status,
};
use crate::persist::History;
use crate::ride::std_provider::types::{ContentBlock, Prompt, Role};
use std::collections::VecDeque;
use uuid::Uuid;

/// One conversation's local session. The history is the Loro document; a run in
/// flight is known by its `run_id` and the live counters the journal keeps
/// current.
pub(crate) struct Session {
    pub(crate) history: History,
    queue: VecDeque<Queued>,
    closed: bool,
    run: Option<String>,
    /// The queued turn currently being driven, so a withdraw cannot pull an
    /// entry the driver already claimed.
    active_item: Option<Uuid>,
    /// The live status the instance retiring on a swap reads to know a turn is
    /// still in flight.
    status: LiveStatus,
    /// Usage of the turn in flight, not yet in history; cleared on settle.
    writing: LiveContext,
    /// A compaction is under way, either queued or already driving.
    compacting: bool,
}

impl Session {
    pub(crate) fn new(history: History, status: LiveStatus, writing: LiveContext) -> Self {
        Self {
            history,
            queue: VecDeque::new(),
            closed: false,
            run: None,
            active_item: None,
            status,
            writing,
            compacting: false,
        }
    }

    /// Repairs a run a daemon left writing, as `mode` says. A reader repairs
    /// nothing: the run belongs to another instance.
    pub(crate) async fn recover_on_boot(
        &mut self,
        mode: BootMode,
    ) -> Result<RecoveryAction, AgentError> {
        let planned = repair(&self.entries().await, &mode);
        if let Some(cut) = planned.settle {
            self.settle(cut).await?;
        }
        for body in planned.append {
            self.append(body).await?;
        }
        Ok(planned.action)
    }

    /// Read the history as engine entries; the Loro document is the source.
    async fn entries(&self) -> Vec<Entry> {
        self.history.context().await.unwrap_or_default()
    }

    /// Append a new record after the current head.
    async fn append(&mut self, body: Body) -> Result<(), AgentError> {
        self.history
            .insert(Entry::new(body))
            .await
            .map_err(|err| AgentError::Unrecorded(err.to_string()))?;
        self.history.persisted().await;
        Ok(())
    }

    /// Rewrite an existing record (the one being written) as it ended.
    async fn settle(&mut self, entry: Entry) -> Result<(), AgentError> {
        self.history
            .rewrite(&entry)
            .await
            .map_err(|err| AgentError::Unrecorded(err.to_string()))?;
        self.history.persisted().await;
        Ok(())
    }

    /// Queue a turn. `as_id` names an inbox turn a take-back can reach.
    pub(crate) fn enqueue(
        &mut self,
        ask: Ask,
        as_id: Option<Uuid>,
        notification: bool,
    ) -> Result<Uuid, AgentError> {
        if self.closed {
            return Err(AgentError::Closed);
        }
        let from_inbox = as_id.is_some() && matches!(ask, Ask::Prompt(..));
        let id = as_id.unwrap_or_else(Uuid::now_v7);
        if self.queue.iter().any(|queued| queued.id == id) {
            return Ok(id);
        }
        self.queue.push_back(Queued {
            id,
            ask,
            from_inbox,
            notification,
        });
        Ok(id)
    }

    /// Removes and returns the newest queued user prompt that has not started
    /// running yet.
    pub(crate) fn withdraw_last_inbox(&mut self) -> Option<Uuid> {
        let pos = self
            .queue
            .iter()
            .rposition(|q| q.from_inbox && !q.notification)?;
        self.queue.remove(pos).map(|q| q.id)
    }

    pub(crate) fn active_item(&self) -> Option<Uuid> {
        self.active_item
    }

    pub(crate) fn take_next(&mut self) -> Option<Queued> {
        let next = self.queue.pop_front();
        self.active_item = next.as_ref().map(|q| q.id);
        next
    }

    pub(crate) fn has_queued(&self) -> bool {
        !self.queue.is_empty()
    }

    /// A compaction is pending if one is queued or one is already driving.
    pub(crate) fn has_compaction_pending(&self) -> bool {
        self.compacting
            || self
                .queue
                .iter()
                .any(|queued| matches!(queued.ask, Ask::Compaction))
    }

    pub(crate) fn set_compacting(&mut self, active: bool) {
        self.compacting = active;
        if active {
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = Status::Compacting;
        }
    }

    pub(crate) fn set_run(&mut self, id: Option<String>) {
        // The retiring instance waits on this live status, not the document: a
        // completed/cancelled/detached turn must release it so a swap can send
        // `stream_gone` instead of waiting out its whole grace period.
        let next = if id.is_some() {
            Status::Answering
        } else {
            Status::Idle
        };
        self.run = id;
        if next == Status::Idle {
            self.active_item = None;
            self.compacting = false;
            *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }

    pub(crate) fn writing_usage(&self) -> Option<crate::ride::std_provider::types::Usage> {
        *self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn running(&self) -> bool {
        self.run.is_some()
    }

    pub(crate) fn run_id(&self) -> Option<String> {
        self.run.clone()
    }

    /// Whether this session has been let go: `close` ran because the agent was
    /// stopped, deleted, or the whole instance is tearing down. A driver that
    /// wakes to a closed session has nothing left to answer.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(crate) fn close(&mut self) {
        self.closed = true;
        self.run = None;
        self.active_item = None;
        self.compacting = false;
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = Status::Idle;
        *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// What a boot over a conversation that may have been cut off has to write: the
/// record being written, settled; the bodies to append after it; and the turn
/// to resume.
///
/// Every decision is here, over the entries alone, so a crash story is a test of
/// this function rather than of a document.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Repair {
    /// The writing record, as it ended. `None` when nothing was being written.
    pub(crate) settle: Option<Entry>,
    /// What to append, in order: owed tool answers first, then the notice.
    pub(crate) append: Vec<Body>,
    pub(crate) action: RecoveryAction,
}

impl Repair {
    fn nothing() -> Self {
        Self {
            settle: None,
            append: Vec::new(),
            action: RecoveryAction::None,
        }
    }
}

/// Plans the repair of `entries`, which are the context a boot reads.
pub(crate) fn repair(entries: &[Entry], mode: &BootMode) -> Repair {
    match mode {
        // A reader, or a hot swap over a live predecessor: the run is not this
        // instance's to touch.
        BootMode::ReadOnly => Repair::nothing(),
        BootMode::Settle { reason } => settle(entries, reason.as_deref()),
        BootMode::Recover { was_compacting } => recover(entries, *was_compacting),
    }
}

/// Ends the run the document left writing without resuming it.
fn settle(entries: &[Entry], reason: Option<&str>) -> Repair {
    let mut planned = Repair::nothing();
    let had_writing = cut_writing(entries, Some(engine::RECOVERED_TOOL_NOTE)).is_some_and(|cut| {
        planned.settle = Some(cut);
        true
    });
    if let Some(owed) = engine::owed_after_tool_results(entries, engine::UNANSWERED) {
        planned.append.push(Body::Provider(owed));
    }
    match reason {
        Some(message) => planned.append.push(Body::Notice(Notice::Failed {
            message: message.to_string(),
        })),
        None if had_writing => planned.append.push(Body::Notice(Notice::Interrupted)),
        None => {}
    }
    planned
}

/// Repairs the shapes a run cut off mid-turn can leave, and says which turn to
/// resume.
fn recover(entries: &[Entry], was_compacting: bool) -> Repair {
    let Some(mut cut) = take_writing(entries) else {
        if was_compacting {
            return Repair {
                action: RecoveryAction::ResumeCompacting,
                ..Repair::nothing()
            };
        }
        if engine::owed_after_tool_results(entries, engine::RECOVERED_UNRUN_TOOL_NOTE).is_some() {
            return Repair {
                append: owed(entries, engine::RECOVERED_UNRUN_TOOL_NOTE),
                action: RecoveryAction::ResumeAnswering,
                ..Repair::nothing()
            };
        }
        return resume_over_last(entries);
    };
    let role = match &cut.body {
        Body::Provider(prompt) => Some(prompt.role),
        _ => None,
    };
    let mut planned = Repair::nothing();
    let resume = match role {
        Some(Role::ToolResult) => {
            end_the_call(&mut cut, Some(engine::RECOVERED_TOOL_NOTE));
            cut.state = engine::State::Cut;
            planned.append = owed(entries, engine::RECOVERED_UNRUN_TOOL_NOTE);
            RecoveryAction::ResumeAnswering
        }
        Some(Role::Assistant) => {
            close_thinking(&mut cut);
            cut.state = engine::State::Cut;
            planned.append = owed(entries, engine::RECOVERED_UNRUN_TOOL_NOTE);
            if planned.append.is_empty() {
                planned.append = ask_to_continue(entries);
            }
            RecoveryAction::ResumeAnswering
        }
        _ => {
            close_thinking(&mut cut);
            cut.state = engine::State::Cut;
            RecoveryAction::ResumeCompacting
        }
    };
    planned.settle = Some(cut);
    planned.action = resume;
    planned
}

/// The turn to resume when nothing was being written: the last thing said
/// decides whether the conversation owes an answer.
fn resume_over_last(entries: &[Entry]) -> Repair {
    let action = match engine::last_prompt(entries).map(|prompt| prompt.role) {
        Some(Role::User | Role::ToolResult | Role::Assistant) => RecoveryAction::ResumeAnswering,
        _ => RecoveryAction::None,
    };
    Repair {
        append: if action == RecoveryAction::None {
            Vec::new()
        } else {
            ask_to_continue(entries)
        },
        action,
        ..Repair::nothing()
    }
}

/// The answer a conversation owes after an assistant turn ended without one.
fn ask_to_continue(entries: &[Entry]) -> Vec<Body> {
    if !engine::last_prompt(entries).is_some_and(|prompt| prompt.role == Role::Assistant) {
        return Vec::new();
    }
    vec![Body::Provider(Prompt::new(
        Role::User,
        vec![ContentBlock::Text(engine::RECOVERED_ANSWER_PROMPT.into())],
    ))]
}

/// The tool answers a cut-off run never wrote.
fn owed(entries: &[Entry], note: &str) -> Vec<Body> {
    engine::owed_after_tool_results(entries, note)
        .map(|owed| vec![Body::Provider(owed)])
        .unwrap_or_default()
}

/// The record being written, read off the entries: the last one in that state.
fn take_writing(entries: &[Entry]) -> Option<Entry> {
    entries
        .iter()
        .rev()
        .find(|entry| entry.state == engine::State::Writing)
        .cloned()
}

/// The record a stop caught `State::Writing`, closed: its thought clock
/// stopped, the tool call it was running ended, and its state cut.
///
/// `tool_note` is the one thing a stop chooses. `Some(note)` keeps what the
/// tool already printed and appends the note — a crash or the breaker cut a
/// tool that really ran. `None` replaces the output with [`engine::UNANSWERED`]
/// — a person stopped it, and what it half-printed is not an answer.
pub(crate) fn cut_writing(entries: &[Entry], tool_note: Option<&str>) -> Option<Entry> {
    let mut cut = take_writing(entries)?;
    close_thinking(&mut cut);
    end_the_call(&mut cut, tool_note);
    cut.state = engine::State::Cut;
    Some(cut)
}

fn end_the_call(entry: &mut Entry, tool_note: Option<&str>) {
    if !matches!(&entry.body, Body::Provider(prompt) if prompt.role == Role::ToolResult) {
        return;
    }
    let result = match tool_note {
        Some(note) => engine::interrupted_preserving_output(entry, note),
        None => engine::interrupted(entry),
    };
    entry.body = Body::Provider(Prompt::tool_results(vec![result]));
}

fn close_thinking(entry: &mut Entry) {
    if entry.thinking_started_at.is_some() && entry.thinking_ended_at.is_none() {
        entry.thinking_ended_at = Some(chrono::Utc::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::ToolResult;

    fn entry(body: Body, state: engine::State) -> Entry {
        let mut entry = Entry::new(body);
        entry.state = state;
        entry
    }

    fn user(text: &str) -> Entry {
        entry(
            Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text(text.into())],
            )),
            engine::State::Done,
        )
    }

    fn answer(text: &str, state: engine::State) -> Entry {
        entry(
            Body::Provider(Prompt::new(
                Role::Assistant,
                vec![ContentBlock::Text(text.into())],
            )),
            state,
        )
    }

    fn tool_result(call: &str, text: &str, state: engine::State) -> Entry {
        entry(
            Body::Provider(Prompt::tool_results(vec![ToolResult {
                tool_use_id: call.into(),
                name: "run".into(),
                content: vec![crate::ride::std_provider::types::ToolResultBlock::Text(
                    text.into(),
                )],
                is_error: false,
                started_at: None,
                ended_at: None,
            }])),
            state,
        )
    }

    fn answer_with_calls(calls: &[&str], state: engine::State) -> Entry {
        let mut content = vec![ContentBlock::Text("running".into())];
        content.extend(calls.iter().map(|id| {
            ContentBlock::ToolCall(crate::ride::std_provider::types::ToolCall {
                id: (*id).to_string(),
                name: "run".to_string(),
                input_json: "null".into(),
                display: None,
            })
        }));
        entry(Body::Provider(Prompt::new(Role::Assistant, content)), state)
    }

    fn said(body: &Body) -> String {
        let Body::Provider(prompt) = body else {
            return String::new();
        };
        prompt
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.as_str()),
                ContentBlock::ToolResult(result) => result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        crate::ride::std_provider::types::ToolResultBlock::Text(text) => {
                            Some(text.as_str())
                        }
                        crate::ride::std_provider::types::ToolResultBlock::Image(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .next(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_reader_repairs_nothing() {
        let entries = vec![user("work"), answer("half", engine::State::Writing)];
        assert_eq!(repair(&entries, &BootMode::ReadOnly), Repair::nothing());
    }

    #[test]
    fn a_settle_ends_the_writing_record_as_cut() {
        let entries = vec![user("work"), answer("half", engine::State::Writing)];
        let planned = repair(&entries, &BootMode::Settle { reason: None });
        assert_eq!(planned.action, RecoveryAction::None);
        let cut = planned.settle.expect("the writing answer is settled");
        assert_eq!(cut.state, engine::State::Cut);
        assert!(
            matches!(
                planned.append.as_slice(),
                [Body::Notice(Notice::Interrupted)]
            ),
            "a stop is noted as a record: {:?}",
            planned.append
        );
    }

    #[test]
    fn a_breaker_settle_notes_why_it_stopped() {
        let entries = vec![user("work"), answer("half", engine::State::Writing)];
        let planned = repair(
            &entries,
            &BootMode::Settle {
                reason: Some("auto-recovery paused after 3 restarts within 5 minutes".into()),
            },
        );
        let notice = planned.append.last().expect("the reason is appended");
        assert!(
            said(notice).is_empty(),
            "a notice carries no prompt body: {notice:?}"
        );
        let Body::Notice(Notice::Failed { message }) = notice else {
            panic!("the breaker's reason is its own notice: {notice:?}");
        };
        assert!(message.contains("auto-recovery paused"));
    }

    #[test]
    fn an_empty_history_has_nothing_to_resume() {
        let planned = repair(
            &[],
            &BootMode::Recover {
                was_compacting: false,
            },
        );
        assert_eq!(planned.action, RecoveryAction::None);
        assert!(planned.append.is_empty());
    }

    #[test]
    fn a_writing_answer_is_cut_and_resumed() {
        let entries = vec![user("work"), answer("half", engine::State::Writing)];
        let planned = repair(
            &entries,
            &BootMode::Recover {
                was_compacting: false,
            },
        );
        assert_eq!(planned.action, RecoveryAction::ResumeAnswering);
        assert_eq!(
            planned.settle.expect("the answer is settled").state,
            engine::State::Cut
        );
        assert_eq!(
            planned.append.len(),
            1,
            "the conversation is asked to go on"
        );
        assert!(said(&planned.append[0]).contains("please continue"));
    }

    #[test]
    fn a_breaker_cutting_a_tool_keeps_what_it_printed() {
        let entries = vec![
            user("work"),
            answer_with_calls(&["a"], engine::State::Done),
            tool_result("a", "half the output", engine::State::Writing),
        ];
        let reason = "auto-recovery paused after 3 restarts within 5 minutes";
        let planned = repair(
            &entries,
            &BootMode::Settle {
                reason: Some(reason.into()),
            },
        );
        let cut = planned.settle.expect("the running call is cut");
        assert_eq!(cut.state, engine::State::Cut, "the running call is cut");
        assert!(
            said(&cut.body).contains("half the output"),
            "its output stands"
        );
        // The settle appends the reason as its own notice, after the cut — not
        // into the tool result it cut.
        let notice = planned.append.last().expect("the reason is appended");
        let Body::Notice(Notice::Failed { message }) = notice else {
            panic!("the breaker's reason is its own notice: {notice:?}");
        };
        assert_eq!(message, reason, "the notice carries the reason");
        assert!(
            !planned
                .append
                .iter()
                .any(|body| matches!(body, Body::Notice(Notice::Interrupted))),
            "no interruption nobody made"
        );
    }

    #[test]
    fn a_breaker_closes_a_half_open_thought() {
        let mut thinking = answer("mid-thought", engine::State::Writing);
        thinking.thinking_started_at = Some(chrono::Utc::now());
        let entries = vec![user("work"), thinking];
        let planned = repair(
            &entries,
            &BootMode::Settle {
                reason: Some("paused".into()),
            },
        );
        let cut = planned.settle.expect("the thought is settled");
        assert_eq!(cut.state, engine::State::Cut);
        assert!(cut.thinking_started_at.is_some(), "it was thinking");
        assert!(cut.thinking_ended_at.is_some(), "the clock is closed");
    }

    #[test]
    fn a_breaker_with_nothing_written_still_says_why_without_an_interruption() {
        let entries = vec![user("work")];
        let planned = repair(
            &entries,
            &BootMode::Settle {
                reason: Some("paused after 3".into()),
            },
        );
        assert!(planned.settle.is_none(), "nothing was being written");
        // With nothing written to cut, the settle still appends the reason as
        // its own notice after the user's words.
        let notice = planned.append.last().expect("the reason is appended");
        let Body::Notice(Notice::Failed { message }) = notice else {
            panic!("the breaker's reason is its own notice: {notice:?}");
        };
        assert!(message.contains("paused after 3"), "the reason is kept");
        assert!(
            !planned
                .append
                .iter()
                .any(|body| matches!(body, Body::Notice(Notice::Interrupted))),
            "no interruption nobody made"
        );
    }

    #[test]
    fn a_plain_settle_with_nothing_written_changes_nothing() {
        let entries = vec![user("work")];
        let planned = repair(&entries, &BootMode::Settle { reason: None });
        assert_eq!(planned, Repair::nothing(), "no record was added");
    }

    #[test]
    fn a_tool_the_daemon_died_under_answers_the_calls_it_never_reached() {
        let entries = vec![
            user("work"),
            answer_with_calls(&["a", "b"], engine::State::Done),
            tool_result("a", "half", engine::State::Writing),
        ];
        let planned = repair(
            &entries,
            &BootMode::Recover {
                was_compacting: false,
            },
        );
        assert_eq!(planned.action, RecoveryAction::ResumeAnswering);
        assert_eq!(
            planned.settle.expect("the cut call is settled").state,
            engine::State::Cut
        );
        let owed = planned.append.first().expect("the owed answer is appended");
        assert!(
            said(owed).contains("did not execute") || said(owed).contains("did not return"),
            "the unrun call says why: {}",
            said(owed)
        );
    }

    #[test]
    fn a_compaction_left_writing_resumes_a_compaction() {
        let summary = entry(
            Body::Compaction(crate::doc::engine::Compaction {
                content: vec![ContentBlock::Text("half".into())],
                kept_from: None,
            }),
            engine::State::Writing,
        );
        let planned = repair(
            &[user("work"), summary],
            &BootMode::Recover {
                was_compacting: true,
            },
        );
        assert_eq!(planned.action, RecoveryAction::ResumeCompacting);
    }

    #[test]
    fn withdraw_last_inbox_pops_newest_user_prompt_only() {
        let mut session = Session::new(
            History::of_agent("a1"),
            std::sync::Arc::new(std::sync::Mutex::new(Status::Idle)),
            std::sync::Arc::new(std::sync::Mutex::new(None)),
        );
        let first = uuid::Uuid::now_v7();
        let second = uuid::Uuid::now_v7();
        let notice = uuid::Uuid::now_v7();
        session
            .enqueue(
                Ask::Prompt(vec![ContentBlock::Text("one".into())], Default::default()),
                Some(first),
                false,
            )
            .unwrap();
        session
            .enqueue(
                Ask::Prompt(vec![ContentBlock::Text("two".into())], Default::default()),
                Some(second),
                false,
            )
            .unwrap();
        session
            .enqueue(
                Ask::Prompt(vec![ContentBlock::Text("done".into())], Default::default()),
                Some(notice),
                true,
            )
            .unwrap();
        session.enqueue(Ask::Resume, None, true).unwrap();

        assert_eq!(session.withdraw_last_inbox(), Some(second));
        assert_eq!(session.withdraw_last_inbox(), Some(first));
        assert_eq!(session.withdraw_last_inbox(), None);
        assert!(session.take_next().is_some());
    }

    /// A driver that woke up to a closed session must see it: `stop` closes the
    /// session while a turn may be awaiting its config, and that is what tells
    /// the driver not to start the run.
    #[test]
    fn a_session_knows_when_it_was_closed() {
        let mut session = Session::new(
            History::of_agent("a1"),
            std::sync::Arc::new(std::sync::Mutex::new(Status::Idle)),
            std::sync::Arc::new(std::sync::Mutex::new(None)),
        );
        assert!(!session.is_closed(), "a fresh session is open");
        session.close();
        assert!(session.is_closed(), "a closed session says so");
    }
}
