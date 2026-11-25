//! The workspace's local session: the one owner of a conversation's
//! [`History`]. It keeps the queue of turns, repairs a run a dead daemon left
//! writing, and drives the in-process agent loop: run, compact,
//! `cancel`. Streamed [`AgentRunEvent`]s are folded back into the document by
//! the journal; nothing here keeps a second history.

use super::{History, LiveContext, LiveStatus};
use crate::workspace::engine::{
    AgentError, Ask, Body, BootMode, Entry, Notice, Queued, RecoveryAction,
};
use ride_std_conversation::engine;
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, Prompt, Role};
use std::collections::VecDeque;
use uuid::Uuid;

/// One conversation's local session. The history is the Loro document; a run
/// in flight is known by its `run_id` and the live counters the journal keeps
/// current.
pub(crate) struct Session {
    pub(crate) history: History,
    queue: VecDeque<Queued>,
    closed: bool,
    run: Option<String>,
    /// The live status the instance retiring on a swap reads to know a turn
    /// is still in flight.
    status: LiveStatus,
    /// Usage of the turn in flight, not yet in history; cleared on settle.
    writing: LiveContext,
    /// A compaction is under way, either queued or already driving: keeps a
    /// document's `Compacting` state from re-queuing itself on every write.
    compacting: bool,
    /// How many compactions a single overflowing turn has already needed: the
    /// circuit breaker over a turn that cannot fit even after being folded.
    overflow_compactions: u8,
}

impl Session {
    pub(crate) fn new(history: History, status: LiveStatus, writing: LiveContext) -> Self {
        Self {
            history,
            queue: VecDeque::new(),
            closed: false,
            run: None,
            status,
            writing,
            compacting: false,
            overflow_compactions: 0,
        }
    }

    /// Repairs a run a daemon left writing, as `mode` says. A reader repairs
    /// nothing: the run belongs to another instance.
    pub(crate) async fn recover_on_boot(
        &mut self,
        mode: BootMode,
    ) -> Result<RecoveryAction, AgentError> {
        match mode {
            BootMode::ReadOnly => Ok(RecoveryAction::None),
            BootMode::Settle { reason } => {
                self.settle_run(reason.as_deref()).await?;
                Ok(RecoveryAction::None)
            }
            BootMode::Recover { was_compacting } => self.recover_run(was_compacting).await,
        }
    }

    /// Ends the run the document left writing without resuming it.
    async fn settle_run(&mut self, reason: Option<&str>) -> Result<(), AgentError> {
        let had_writing = if let Some(mut cut) = self.take_writing().await {
            self.close_thinking(&mut cut);
            self.end_the_call(&mut cut);
            cut.state = ride_std_conversation::engine::State::Cut;
            self.settle(cut).await?;
            true
        } else {
            false
        };
        self.answer_missing(engine::UNANSWERED).await?;
        if let Some(message) = reason {
            self.append(Body::Notice(Notice::Failed {
                message: message.to_string(),
            }))
            .await?;
        } else if had_writing {
            self.append(Body::Notice(Notice::Interrupted)).await?;
        }
        Ok(())
    }

    /// Repairs the shapes a run cut off mid-turn can leave, and says which
    /// turn to resume.
    async fn recover_run(&mut self, was_compacting: bool) -> Result<RecoveryAction, AgentError> {
        let Some(mut cut) = self.take_writing().await else {
            if was_compacting {
                return Ok(RecoveryAction::ResumeCompacting);
            }
            if self
                .answer_missing(engine::RECOVERED_UNRUN_TOOL_NOTE)
                .await?
            {
                return Ok(RecoveryAction::ResumeAnswering);
            }
            return self.resume_over_last().await;
        };
        let role = match &cut.body {
            Body::Provider(prompt) => Some(prompt.role),
            _ => None,
        };
        match role {
            Some(Role::ToolResult) => {
                self.end_the_call(&mut cut);
                cut.state = ride_std_conversation::engine::State::Cut;
                self.settle(cut).await?;
                self.answer_missing(engine::RECOVERED_UNRUN_TOOL_NOTE)
                    .await?;
                Ok(RecoveryAction::ResumeAnswering)
            }
            Some(Role::Assistant) => {
                self.close_thinking(&mut cut);
                cut.state = ride_std_conversation::engine::State::Cut;
                self.settle(cut).await?;
                if !self
                    .answer_missing(engine::RECOVERED_UNRUN_TOOL_NOTE)
                    .await?
                {
                    self.ask_to_continue().await?;
                }
                Ok(RecoveryAction::ResumeAnswering)
            }
            _ => {
                self.close_thinking(&mut cut);
                cut.state = ride_std_conversation::engine::State::Cut;
                self.settle(cut).await?;
                Ok(RecoveryAction::ResumeCompacting)
            }
        }
    }

    async fn resume_over_last(&mut self) -> Result<RecoveryAction, AgentError> {
        Ok(
            match engine::last_prompt(&self.entries().await).map(|prompt| prompt.role) {
                Some(Role::User | Role::ToolResult) => RecoveryAction::ResumeAnswering,
                Some(Role::Assistant) => {
                    self.ask_to_continue().await?;
                    RecoveryAction::ResumeAnswering
                }
                _ => RecoveryAction::None,
            },
        )
    }

    /// The record being written, read off the history. Settling it rewrites
    /// it by id in place — a Loro document has no physical removal.
    async fn take_writing(&mut self) -> Option<Entry> {
        self.entries()
            .await
            .into_iter()
            .rev()
            .find(|e| e.state == ride_std_conversation::engine::State::Writing)
    }

    fn end_the_call(&self, entry: &mut Entry) {
        if matches!(&entry.body, Body::Provider(prompt) if prompt.role == Role::ToolResult) {
            entry.body = Body::Provider(Prompt::tool_results(vec![
                engine::interrupted_preserving_output(entry, engine::RECOVERED_TOOL_NOTE),
            ]));
        }
    }

    fn close_thinking(&self, entry: &mut Entry) {
        if entry.thinking_started_at.is_some() && entry.thinking_ended_at.is_none() {
            entry.thinking_ended_at = Some(chrono::Utc::now());
        }
    }

    async fn answer_missing(&mut self, note: &str) -> Result<bool, AgentError> {
        let entries = self.entries().await;
        match engine::owed_after_tool_results(&entries, note) {
            Some(owed) => {
                self.append(Body::Provider(owed)).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn ask_to_continue(&mut self) -> Result<(), AgentError> {
        let entries = self.entries().await;
        if !engine::last_prompt(&entries).is_some_and(|prompt| prompt.role == Role::Assistant) {
            return Ok(());
        }
        self.append(Body::Provider(Prompt::new(
            Role::User,
            vec![ContentBlock::Text(engine::RECOVERED_ANSWER_PROMPT.into())],
        )))
        .await
    }

    /// Read the history as engine entries; the Loro document is the source.
    async fn entries(&self) -> Vec<Entry> {
        let context = self.history.context().await.unwrap_or_default();
        super::prompt::entries(&context)
    }

    /// Append a new record after the current head.
    async fn append(&mut self, body: Body) -> Result<(), AgentError> {
        let entry = Entry::new(body);
        let after = self.history.last_id();
        self.history
            .insert(super::prompt::record(&entry, after))
            .await
            .map_err(|err| AgentError::Unrecorded(err.to_string()))?;
        self.history.persisted().await;
        Ok(())
    }

    /// Rewrite an existing record (the one being written) as it ended.
    async fn settle(&mut self, entry: Entry) -> Result<(), AgentError> {
        self.history
            .rewrite(super::prompt::record(&entry, None))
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
        // A fresh word starts a fresh budget of overflow compactions.
        if matches!(ask, Ask::Prompt(..)) {
            self.overflow_compactions = 0;
        }
        self.queue.push_back(Queued {
            id,
            ask,
            from_inbox,
            notification,
        });
        // A word addressed to the agent starts a run: say so in the document
        // synchronously, before the caller returns, so a listing taken right
        // after a send sees the turn already underway. A notice about work
        // done elsewhere does not wake a stopped agent.
        if !notification {
            let _ = self
                .history
                .set_state(&crate::workspace::engine::Status::Answering);
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) =
                crate::workspace::engine::Status::Answering;
        }
        Ok(id)
    }

    pub(crate) fn retain_inbox(&mut self, keep: std::collections::HashSet<Uuid>) {
        self.queue.retain(|q| !q.from_inbox || keep.contains(&q.id));
    }

    pub(crate) fn take_next(&mut self) -> Option<Queued> {
        self.queue.pop_front()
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
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) =
                crate::workspace::engine::Status::Compacting;
        }
    }

    pub(crate) fn note_overflow_compaction(&mut self) -> u8 {
        self.overflow_compactions = self.overflow_compactions.saturating_add(1);
        self.overflow_compactions
    }

    pub(crate) fn reset_overflow_compactions(&mut self) {
        self.overflow_compactions = 0;
    }

    /// The tail was itself too big on the last fold: fold the whole context.
    pub(crate) fn overflow_needs_whole_fold(&self) -> bool {
        self.overflow_compactions >= 2
    }

    pub(crate) fn set_run(&mut self, id: Option<String>) {
        // The retiring instance waits on this live status, not the document:
        // a completed/cancelled/detached turn must release it so a swap can
        // send `stream_gone` instead of waiting out its whole grace period.
        let next = if id.is_some() {
            crate::workspace::engine::Status::Answering
        } else {
            crate::workspace::engine::Status::Idle
        };
        self.run = id;
        if next == crate::workspace::engine::Status::Idle {
            self.compacting = false;
            *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }

    pub(crate) fn writing_usage(
        &self,
    ) -> Option<ride_std_conversation::wit::ride::std_protocol::types::Usage> {
        *self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn running(&self) -> bool {
        self.run.is_some()
    }

    pub(crate) fn run_id(&self) -> Option<String> {
        self.run.clone()
    }

    pub(crate) fn close(&mut self) {
        self.closed = true;
        self.run = None;
        self.compacting = false;
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) =
            crate::workspace::engine::Status::Idle;
        *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::engine::{BootMode, State};
    use ride_std_conversation::wit::ride::std_protocol::types::{
        ContentBlock, Prompt, Role, ToolResultBlock,
    };

    fn entry(body: Body, state: State) -> ride_std_conversation::engine::Entry {
        let mut e = Entry::new(body);
        e.state = state;
        e
    }

    fn user(text: &str) -> ride_std_conversation::engine::Entry {
        entry(
            Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text(text.into())],
            )),
            State::Done,
        )
    }

    fn answer(text: &str, state: State) -> ride_std_conversation::engine::Entry {
        entry(
            Body::Provider(Prompt::new(
                Role::Assistant,
                vec![ContentBlock::Text(text.into())],
            )),
            state,
        )
    }

    fn session(entries: Vec<ride_std_conversation::engine::Entry>) -> Session {
        let records: Vec<_> = entries
            .iter()
            .map(|e| ride_std_conversation::prompt::record(e, None))
            .collect();
        Session::new(
            History::from_records("a1", &records).expect("a history from records"),
            std::sync::Arc::new(std::sync::Mutex::new(
                crate::workspace::engine::Status::Idle,
            )),
            std::sync::Arc::new(std::sync::Mutex::new(None)),
        )
    }

    fn states(s: &Session) -> Vec<ride_std_conversation::State> {
        futures::executor::block_on(async {
            s.history
                .context()
                .await
                .unwrap()
                .iter()
                .map(|m| m.state)
                .collect()
        })
    }

    fn tool_result(call: &str, text: &str, state: State) -> ride_std_conversation::engine::Entry {
        entry(
            Body::Provider(Prompt::tool_results(vec![
                ride_std_conversation::wit::ride::std_protocol::types::ToolResult {
                    tool_use_id: call.into(),
                    name: "run".into(),
                    content: vec![ToolResultBlock::Text(text.into())],
                    is_error: false,
                    started_at: None,
                    ended_at: None,
                },
            ])),
            state,
        )
    }

    fn answer_with_calls(calls: &[&str], state: State) -> ride_std_conversation::engine::Entry {
        let mut content = vec![ContentBlock::Text("running".into())];
        content.extend(calls.iter().map(|id| {
            ContentBlock::ToolCall(
                ride_std_conversation::wit::ride::std_protocol::types::ToolCall {
                    id: (*id).to_string(),
                    name: "run".to_string(),
                    input_json: "null".into(),
                    display: None,
                },
            )
        }));
        entry(Body::Provider(Prompt::new(Role::Assistant, content)), state)
    }

    fn entries(s: &Session) -> Vec<ride_std_conversation::engine::Entry> {
        futures::executor::block_on(s.entries())
    }

    fn said(entry: &ride_std_conversation::engine::Entry) -> String {
        let Body::Provider(prompt) = &entry.body else {
            return String::new();
        };
        prompt
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.as_str()),
                ContentBlock::ToolResult(r) => r
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ToolResultBlock::Text(text) => Some(text.as_str()),
                        _ => None,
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
        let mut s = session(vec![user("work"), answer("half", State::Writing)]);
        let before = states(&s);
        let action = futures::executor::block_on(s.recover_on_boot(BootMode::ReadOnly)).unwrap();
        assert_eq!(action, RecoveryAction::None);
        assert_eq!(states(&s), before, "a reader changes no record");
    }

    #[test]
    fn a_settle_ends_the_writing_record_as_cut() {
        let mut s = session(vec![user("work"), answer("half", State::Writing)]);
        let action =
            futures::executor::block_on(s.recover_on_boot(BootMode::Settle { reason: None }))
                .unwrap();
        assert_eq!(action, RecoveryAction::None);
        let states = states(&s);
        assert_eq!(
            states[1],
            ride_std_conversation::State::Cut,
            "the writing answer is cut"
        );
        assert!(
            matches!(states.last().unwrap(), ride_std_conversation::State::Done),
            "a stop is noted as a record"
        );
    }

    #[test]
    fn a_breaker_settle_notes_why_it_stopped() {
        let mut s = session(vec![user("work"), answer("half", State::Writing)]);
        futures::executor::block_on(s.recover_on_boot(BootMode::Settle {
            reason: Some("auto-recovery paused after 3 restarts within 5 minutes".into()),
        }))
        .unwrap();
        let context = futures::executor::block_on(s.history.context()).unwrap();
        let last = context.last().unwrap();
        let text = serde_json::to_string(&last.prompt).unwrap();
        assert!(
            text.contains("auto-recovery paused"),
            "the reason is kept: {text}"
        );
    }

    #[test]
    fn an_empty_history_has_nothing_to_resume() {
        let mut s = session(vec![]);
        let action = futures::executor::block_on(s.recover_on_boot(BootMode::Recover {
            was_compacting: false,
        }))
        .unwrap();
        assert_eq!(action, RecoveryAction::None);
    }

    #[test]
    fn a_writing_answer_is_cut_and_resumed() {
        let mut s = session(vec![user("work"), answer("half", State::Writing)]);
        let action = futures::executor::block_on(s.recover_on_boot(BootMode::Recover {
            was_compacting: false,
        }))
        .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        assert_eq!(states(&s)[1], ride_std_conversation::State::Cut);
    }

    #[test]
    fn a_breaker_cutting_a_tool_keeps_what_it_printed() {
        let mut s = session(vec![
            user("work"),
            answer_with_calls(&["a"], State::Done),
            tool_result("a", "half the output", State::Writing),
        ]);
        let reason = "auto-recovery paused after 3 restarts within 5 minutes";
        futures::executor::block_on(s.recover_on_boot(BootMode::Settle {
            reason: Some(reason.into()),
        }))
        .unwrap();
        let all = entries(&s);
        let cut = &all[2];
        assert_eq!(cut.state, State::Cut, "the running call is cut");
        assert!(said(cut).contains("half the output"), "its output stands");
        assert!(
            said(cut).contains("auto-recovery paused"),
            "the reason is written"
        );
    }

    #[test]
    fn a_breaker_closes_a_half_open_thought() {
        let mut thinking = answer("mid-thought", State::Writing);
        thinking.thinking_started_at = Some(chrono::Utc::now());
        let mut s = session(vec![user("work"), thinking]);
        futures::executor::block_on(s.recover_on_boot(BootMode::Settle {
            reason: Some("paused".into()),
        }))
        .unwrap();
        let all = entries(&s);
        assert_eq!(all[1].state, State::Cut);
        assert!(all[1].thinking_started_at.is_some(), "it was thinking");
        assert!(all[1].thinking_ended_at.is_some(), "the clock is closed");
    }

    #[test]
    fn a_breaker_with_nothing_written_still_says_why_without_an_interruption() {
        let mut s = session(vec![user("work")]);
        futures::executor::block_on(s.recover_on_boot(BootMode::Settle {
            reason: Some("paused after 3".into()),
        }))
        .unwrap();
        let all = entries(&s);
        let last = all.last().unwrap();
        assert!(said(last).contains("paused after 3"), "the reason is kept");
        assert!(
            !all.iter()
                .any(|e| matches!(&e.body, Body::Notice(Notice::Interrupted))),
            "no interruption nobody made"
        );
    }

    #[test]
    fn a_plain_settle_with_nothing_written_changes_nothing() {
        let mut s = session(vec![user("work")]);
        let before = states(&s);
        futures::executor::block_on(s.recover_on_boot(BootMode::Settle { reason: None })).unwrap();
        assert_eq!(states(&s), before, "no record was added");
    }

    #[test]
    fn a_tool_the_daemon_died_under_answers_the_calls_it_never_reached() {
        let mut s = session(vec![
            user("work"),
            answer_with_calls(&["a", "b"], State::Done),
            tool_result("a", "half", State::Writing),
        ]);
        let action = futures::executor::block_on(s.recover_on_boot(BootMode::Recover {
            was_compacting: false,
        }))
        .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        let all = entries(&s);
        assert_eq!(all[2].state, State::Cut, "the cut call keeps its output");
        let last = all.last().unwrap();
        let Body::Provider(prompt) = &last.body else {
            panic!("owed result")
        };
        let unrun = prompt
            .content
            .iter()
            .find_map(|b| match b {
                ContentBlock::ToolResult(r) if r.tool_use_id == "b" => Some(r),
                _ => None,
            })
            .expect("the unrun call is answered");
        assert!(
            unrun.content.iter().any(|b| match b {
                ToolResultBlock::Text(text) =>
                    text.contains("did not execute") || text.contains("did not return"),
                _ => false,
            }),
            "the unrun call says why"
        );
    }

    #[test]
    fn retain_inbox_keeps_turns_no_client_left() {
        let mut s = session(vec![]);
        // A resume carries an id but is not from the inbox: a take-back that
        // keeps nothing must still leave it queued.
        s.enqueue(Ask::Resume, Some(uuid::Uuid::now_v7()), true)
            .unwrap();
        s.retain_inbox(std::collections::HashSet::new());
        assert!(futures::executor::block_on(s.history.context()).is_ok());
        // The queue still holds the resume (take_next returns it).
        assert!(
            s.take_next().is_some(),
            "a non-inbox turn survives take-back"
        );
    }
}
