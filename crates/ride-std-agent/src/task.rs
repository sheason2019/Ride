//! The agent's task. A run goes step by step: it is configured, takes in
//! what is asked, in order, compacting where a compaction is, answers, and
//! runs the tool calls the answer makes, one after another. It goes on while
//! prompts arrive or tool results await an answer, and leaves the agent idle.
//! What a step makes is the task's own as it comes, and joins the history
//! once the store has kept it; so a stop loses none of it. An answer or a
//! summary is kept from its first increment on, as the head being written,
//! so a process that ends meanwhile loses at most its last second.

use crate::agent::Command;
use crate::ai::{ContentBlock, Prompt, PromptDelta, Role, ToolCall, ToolResult, ToolSpec, Usage};
use crate::step::{self, Made, Step};
use chrono::{DateTime, Utc};
use futures::future::pending;
use futures::{FutureExt, StreamExt};
use ride_std_core::engine::{self, Body, Entry, Notice, State};
use ride_std_core::engine::{
    AgentConfig, AgentError, Ask, BootMode, Change, ConfigModule, Event, Module, Queued,
    RecoveryAction, Status, View,
};
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) struct Task<M> {
    /// From the last compaction on.
    history: Vec<Entry<M>>,
    /// Oldest first, each with the id its send gave it.
    queue: VecDeque<Queued<M>>,
    /// Busy exactly while a run is in flight. Hung by `attach`, before the
    /// serve loop starts.
    status: Option<watch::Sender<Status>>,
    /// What the provider last counted of the history: the answer being
    /// written's request as it is reported, or else the last answer's. The
    /// workspace hears it as events; no local reader watches it here.
    context: Option<Usage>,
    /// Whether nothing more is sent or reset.
    closed: bool,
    configure: Box<dyn ConfigModule<M>>,
    module: Box<dyn Module<M>>,
    run: Option<Run<M>>,
}

/// The run in flight.
struct Run<M> {
    /// What it runs with, once configured.
    config: Option<Arc<AgentConfig<M>>>,
    /// `config.tools` as the model sees them, in their order.
    specs: Arc<[ToolSpec]>,
    kind: Kind,
    step: Step<M>,
    /// The answer, or the summary, being written.
    answer: Vec<ContentBlock>,
    /// Where it is kept, once anything of it came.
    open: Option<Open>,
    /// The record the running call opened for its result: appended as the
    /// call started, and written over as it answered.
    result: Option<Entry<M>>,
    /// What the provider has reported so far of the last request.
    usage: Usage,
    /// Whether the history awaits an answer: to a prompt taken in, or to tool
    /// results.
    answer_due: bool,
}

/// The entry an answer or a summary is kept as while it is written.
struct Open {
    id: Uuid,
    at: DateTime<Utc>,
    /// When the answer's thinking began, and when it gave way to what
    /// follows.
    thinking_started_at: Option<DateTime<Utc>>,
    thinking_ended_at: Option<DateTime<Utc>>,
}

impl<M> Run<M> {
    /// The answer or the summary being written, as far as it got, in
    /// `state`: none until anything of it came.
    /// The answer being written, as far as it got, in `state`: none until
    /// anything of it came. A summary is not written this way: it is folded
    /// whole and kept in one record, so a run that folds one has no head.
    fn written(&self, state: State) -> Option<Entry<M>> {
        let open = self.open.as_ref()?;
        let body = Body::Provider(Prompt::new(Role::Assistant, self.answer.clone()));
        Some(Entry {
            id: open.id,
            at: open.at,
            body,
            meta: None,
            usage: (!self.usage.is_empty()).then_some(self.usage),
            state,
            thinking_started_at: open.thinking_started_at,
            thinking_ended_at: open.thinking_ended_at,
        })
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Configure,
    Answer,
    Tools,
    Compact,
}

impl<M: Clone + Send + Sync + 'static> Task<M> {
    /// The watch the handle reads the status from.
    fn status(&self) -> &watch::Sender<Status> {
        self.status.as_ref().expect("the run's watch is hung")
    }

    pub(crate) fn new(
        history: Vec<Entry<M>>,
        configure: Box<dyn ConfigModule<M>>,
        module: Box<dyn Module<M>>,
    ) -> Self {
        Self {
            context: engine::context(&history),
            history,
            queue: VecDeque::new(),
            status: None,
            closed: false,
            configure,
            module,
            run: None,
        }
    }

    /// Hangs the run's watch: where the handle reads the status from, before
    /// the serve loop starts.
    pub(crate) fn attach(&mut self, status: watch::Sender<Status>) {
        self.status = Some(status);
    }

    /// Takes what is asked of the agent and what its run makes, one at a
    /// time, until every handle is gone.
    pub(crate) async fn serve(mut self, mut commands: UnboundedReceiver<Command<M>>) {
        loop {
            if *self.status().borrow() == Status::Idle && !self.queue.is_empty() {
                self.start();
            }
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.command(command).await,
                    None => break,
                },
                made = next(&mut self.run) => self.made(made).await,
            }
        }
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("task serve loop ended");
        }
        // The channel closing is this module's `teardown`, not a person
        // stopping the run: the process is going, and the document must keep
        // saying the run was answering so the next boot can resume it. A
        // stop here would write `interrupted` over it, and the next boot
        // would read an abandoned turn as one somebody ended.
        if self.closed {
            self.stop(Status::Interrupted).await;
        } else {
            self.run = None;
            self.module.on_event(&Event::Detached);
        }
    }

    /// Repairs what a run cut off with its process left, as `mode` says, and
    /// answers what the workspace should schedule over the repaired history.
    ///
    /// A reader's boot (a stream, a listing during a swap) repairs nothing:
    /// the run belongs to another instance, and cutting its turn here would
    /// end one that instance is still answering.
    pub(crate) async fn recover_on_boot(
        &mut self,
        mode: BootMode,
    ) -> Result<RecoveryAction, AgentError> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!(
                "task recover: {} entries, writing={} mode={mode:?}",
                self.history.len(),
                self.history.iter().any(|e| e.state == State::Writing)
            );
        }
        match mode {
            BootMode::ReadOnly => Ok(RecoveryAction::None),
            BootMode::Settle { reason } => {
                self.settle_run(reason.as_deref()).await?;
                Ok(RecoveryAction::None)
            }
            BootMode::Recover { was_compacting } => self.recover_run(was_compacting).await,
        }
    }

    /// Ends the run the document left writing without resuming it: what a
    /// boot does when it must not try again. The record it was writing ends
    /// cut — a thought it left open stops here, and a call the process died
    /// under keeps what it printed and says so, like any other cut — the
    /// calls its round never reached are answered, and the stop is noted.
    ///
    /// A breaker's stop is noted whether or not anything was being written:
    /// three crashes in a row can all land before the first word of an
    /// answer, and a person reading the history has to find out why nothing
    /// came. A stop that is not a breaker's is noted only when there was a
    /// record to end — with nothing to end, nothing was interrupted.
    async fn settle_run(&mut self, reason: Option<&str>) -> Result<(), AgentError> {
        let had_writing = if let Some(mut cut) = self.take_writing() {
            self.close_thinking(&mut cut);
            self.end_the_call(&mut cut);
            cut.state = State::Cut;
            self.settle(cut).await?;
            true
        } else {
            false
        };
        self.answer_missing(engine::UNANSWERED).await?;
        if let Some(message) = reason {
            self.append(
                Body::Notice(Notice::Failed {
                    message: message.to_string(),
                }),
                None,
            )
            .await?;
        } else if had_writing {
            self.append(Body::Notice(Notice::Interrupted), None).await?;
        }
        Ok(())
    }

    /// Repairs the shapes a run cut off mid-turn can leave, and says which
    /// turn to resume: the tool it died under keeps what it printed and says
    /// it was cut; the calls its round never reached are answered as not run;
    /// an answer cut short is cut, and the turn goes on from it.
    async fn recover_run(&mut self, was_compacting: bool) -> Result<RecoveryAction, AgentError> {
        let Some(mut cut) = self.take_writing() else {
            // Nothing was being written when the process went: the turn was
            // taken in but nothing streamed yet, or every call of its round
            // had already answered. What the round is owed is still owed.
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
                // The daemon died under a call: what the call printed stands,
                // and the note says why nothing more came. The round's other
                // calls, never reached, are answered as not run.
                self.end_the_call(&mut cut);
                cut.state = State::Cut;
                self.settle(cut).await?;
                self.answer_missing(engine::RECOVERED_UNRUN_TOOL_NOTE)
                    .await?;
                Ok(RecoveryAction::ResumeAnswering)
            }
            Some(Role::Assistant) => {
                self.close_thinking(&mut cut);
                cut.state = State::Cut;
                self.settle(cut).await?;
                // The turn goes on: with the calls it never ran answered, or
                // — an answer that made none — with a line saying where to
                // pick up, since a request may not end on the model's turn.
                if !self
                    .answer_missing(engine::RECOVERED_UNRUN_TOOL_NOTE)
                    .await?
                {
                    self.ask_to_continue().await?;
                }
                Ok(RecoveryAction::ResumeAnswering)
            }
            _ => {
                // A summary being folded when the process went. One cut short
                // replaces nothing, so it ends cut and folding runs again.
                self.close_thinking(&mut cut);
                cut.state = State::Cut;
                self.settle(cut).await?;
                Ok(RecoveryAction::ResumeCompacting)
            }
        }
    }

    /// What a turn goes on from when nothing was being written, read off its
    /// last record: a prompt no answer came for, a round of results waiting
    /// for one, or an answer cut off at its end.
    async fn resume_over_last(&mut self) -> Result<RecoveryAction, AgentError> {
        Ok(
            match engine::last_prompt(&self.history).map(|prompt| prompt.role) {
                Some(Role::User | Role::ToolResult) => RecoveryAction::ResumeAnswering,
                Some(Role::Assistant) => {
                    self.ask_to_continue().await?;
                    RecoveryAction::ResumeAnswering
                }
                _ => RecoveryAction::None,
            },
        )
    }

    /// The record being written, taken off the history: the head a settle
    /// writes over, or the one a recovery repairs.
    fn take_writing(&mut self) -> Option<Entry<M>> {
        self.history.pop_if(|entry| entry.state == State::Writing)
    }

    /// Ends the call `entry` stands for, when it is one: what the call
    /// printed stands, and the note says why nothing more came. A record left
    /// as the empty opening the call started as would read as a call that
    /// answered with nothing, which is a lie about what it did.
    fn end_the_call(&self, entry: &mut Entry<M>) {
        if matches!(&entry.body, Body::Provider(prompt) if prompt.role == Role::ToolResult) {
            entry.body = Body::Provider(Prompt::tool_results(vec![
                engine::interrupted_preserving_output(entry, engine::RECOVERED_TOOL_NOTE),
            ]));
        }
    }

    /// Ends a thought the process left open: left so, its clock would walk on
    /// with no run behind it.
    fn close_thinking(&self, entry: &mut Entry<M>) {
        if entry.thinking_started_at.is_some() && entry.thinking_ended_at.is_none() {
            entry.thinking_ended_at = Some(Utc::now());
        }
    }

    /// Answers the calls of the rear round that nothing answered yet, as not
    /// run, with `note` saying why; whether any were owed. A round a person's
    /// stop ends and a round a boot repairs both leave their calls unrun, and
    /// the two say so differently: one was a stop, the other a process that
    /// went.
    async fn answer_missing(&mut self, note: &str) -> Result<bool, AgentError> {
        let owed = engine::owed_after_tool_results(&self.history, note);
        match owed {
            Some(owed) => {
                self.append(Body::Provider(owed), None).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Says where the answer left off, when the last thing the model reads is
    /// the model's own turn: a request that ends there is refused, and the
    /// resumed turn would never run.
    ///
    /// Nothing is said when it does not: an answer cut off before its first
    /// word leaves no record the model reads, so the turn already ends on
    /// what asked for it, and a line here would be two turns of the same side
    /// in a row — a request no provider takes.
    async fn ask_to_continue(&mut self) -> Result<(), AgentError> {
        if !engine::last_prompt(&self.history).is_some_and(|prompt| prompt.role == Role::Assistant)
        {
            return Ok(());
        }
        let line = engine::RECOVERED_ANSWER_PROMPT;
        self.append(
            Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text { text: line.into() }],
            )),
            None,
        )
        .await
    }

    async fn command(&mut self, command: Command<M>) {
        match command {
            Command::Send(ask, as_id, notification, reply) => {
                let _ = reply.send(self.send(ask, as_id, notification));
            }
            Command::Interrupt(reply) => {
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("task interrupt command");
                }
                let running = self.run.is_some();
                if running {
                    self.stop(Status::Interrupted).await;
                } else if self
                    .answer_missing(engine::UNANSWERED)
                    .await
                    .unwrap_or(false)
                {
                    let _ = self.append(Body::Notice(Notice::Interrupted), None).await;
                    self.set_status(Status::Interrupted);
                }
                let _ = reply.send(running);
            }
            Command::Inspect(inspect) => {
                let status = self.status().borrow().clone();
                let writing = (self.run.as_ref()).and_then(|run| run.written(State::Writing));
                inspect(&View {
                    history: &self.history,
                    writing: writing.as_ref(),
                    queue: &self.queue,
                    status: &status,
                });
            }
            Command::RetainInbox(keep) => {
                self.queue
                    .retain(|queued| !queued.from_inbox || keep.contains(&queued.id));
            }
            Command::Close(reply) => {
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("task close command");
                }
                self.closed = true;
                self.stop(Status::Interrupted).await;
                let _ = reply.send(());
            }
        }
    }

    fn send(
        &mut self,
        ask: Ask<M>,
        as_id: Option<Uuid>,
        notification: bool,
    ) -> Result<Uuid, AgentError> {
        if self.closed {
            return Err(AgentError::Closed);
        }
        // A resume asks for the turn already in the history: it has nothing
        // to queue, so it is refused nothing by a run in flight, a queue
        // behind it, or a stop the repair a boot ran is already past.
        if matches!(ask, Ask::Resume)
            && (self.run.is_some() || self.status().borrow().stopped() || !self.queue.is_empty())
        {
            return Ok(as_id.unwrap_or_else(Uuid::now_v7));
        }
        // Only a turn a client left in an inbox is one a take-back can name:
        // a resume, a compaction and a boot's own repairs carry an id of
        // their own, and dropping them because that id is not on the client's
        // list would lose a turn nobody asked again for.
        let from_inbox = as_id.is_some() && matches!(ask, Ask::Prompt(..));
        let id = as_id.unwrap_or_else(Uuid::now_v7);
        // 为什么：consume_inbox 的两个入口（流与 serve_inboxes 周期）可能在
        // mark_taken 落盘前并发到达，队列幂等是最后一道防线。同 id 的消息
        // 只排一次；已在排的当作再次发送的同一封，直接回它的 id。
        if self.queue.iter().any(|queued| queued.id == id) {
            return Ok(id);
        }
        // 为什么：/compact 的愿望可能被反复写入文档（状态未清、订阅重放），
        // 一份 Compaction 在队里等跑或正在跑时，再来的都当作同一份：
        // 直接回已有的 id，不重复入队——否则总结完又排上总结，无限循环。
        if matches!(ask, Ask::Compaction) {
            if let Some(existing) = self
                .queue
                .iter()
                .find(|queued| matches!(queued.ask, Ask::Compaction))
            {
                return Ok(existing.id);
            }
            if self
                .run
                .as_ref()
                .is_some_and(|run| matches!(run.kind, Kind::Compact))
            {
                return Ok(id);
            }
        }
        self.queue.push_back(Queued {
            id,
            ask,
            from_inbox,
            notification,
        });
        let stopped = self.status().borrow().stopped();
        // What the user stopped stays stopped: a notice about work done
        // elsewhere queues for the next turn the user asks for, and only
        // words addressed to the agent wake it.
        if stopped && !notification {
            self.set_status(Status::Idle);
        }
        Ok(id)
    }

    /// Starts a run that answers what is queued. The run owes no answer of
    /// its own until its first turn is taken in.
    fn start(&mut self) {
        self.set_status(Status::Answering);
        self.run = Some(Run {
            config: None,
            specs: Vec::new().into(),
            kind: Kind::Configure,
            step: step::configure(self.configure.configure()),
            answer: Vec::new(),
            open: None,
            result: None,
            usage: Usage::default(),
            answer_due: false,
        });
    }

    /// Takes what the run made: one more piece of its step, the step done,
    /// or why the run fails.
    async fn made(&mut self, made: Result<Option<Made<M>>, AgentError>) {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!(
                "task made: {:?}",
                made.as_ref().map(|m| m.as_ref().map(|_| "some"))
            );
        }
        let done = match made {
            Ok(Some(made)) => self.take(made).await,
            Ok(None) => self.step_done().await,
            Err(err) => Err(err),
        };
        if let Err(err) = done {
            if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                eprintln!("task made failed: {err:?}");
            }
            self.stop(Status::Failed(err.to_string())).await;
        }
    }

    async fn take(&mut self, made: Made<M>) -> Result<(), AgentError> {
        match made {
            Made::Configured(config) => {
                let run = self.run();
                run.specs = config.tool_specs.clone().into();
                run.config = Some(config);
            }
            Made::Delta(delta) => return self.delta(delta).await,
            Made::ToolStarted { at, call } => {
                // The call's result joins the history as the call starts, at
                // its own place: what it prints is written into that place
                // while it runs, so a screen draws a call that has not
                // answered yet from the conversation itself. The entry is
                // kept here, for the settle that ends it.
                let mut opened = Entry::new(
                    Body::Provider(Prompt::tool_results(vec![ToolResult {
                        tool_use_id: call.id.clone(),
                        name: call.name.clone(),
                        content: Vec::new(),
                        is_error: false,
                        started_at: Some(at),
                        ended_at: None,
                    }])),
                    None,
                );
                opened.state = State::Writing;
                self.record(opened.clone()).await?;
                self.run().result = Some(opened);
            }
            Made::ToolDone(result) => {
                // The record the call opened is settled with what the call
                // answered: the place it stands at is the whole of it, and
                // the call's result is that place from here on.
                if let Some(mut open) = self.run().result.take() {
                    open.body = Body::Provider(Prompt::tool_results(vec![result]));
                    open.state = State::Done;
                    self.settle(open).await?;
                }
            }
            Made::Compacted { summary, usage } => {
                // The whole summary at once: a folded one is not streamed, so
                // the history it replaces changes in one record and no screen
                // ever reads half of it. Its counts are of the requests that
                // wrote it, which is what the summary leaves the agent
                // standing on.
                let mut entry = Entry::new(Body::Compaction(summary), None);
                entry.usage = (!usage.is_empty()).then_some(usage);
                self.record(entry).await?;
            }
        }
        Ok(())
    }

    /// Folds `delta` into what is being written, kept from the first one on.
    async fn delta(&mut self, delta: PromptDelta) -> Result<(), AgentError> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("task delta: {delta:?}");
        }
        if self.run().open.is_none() {
            self.open().await?;
        }
        let times = {
            let at = Utc::now();
            let open = self.run().open.as_mut().expect("it is open");
            let mut changed = false;
            if matches!(&delta, PromptDelta::Thinking(_)) {
                if open.thinking_started_at.is_none() {
                    open.thinking_started_at = Some(at);
                    changed = true;
                }
            } else if open.thinking_started_at.is_some() && open.thinking_ended_at.is_none() {
                open.thinking_ended_at = Some(at);
                changed = true;
            }
            changed.then_some((open.id, open.thinking_started_at, open.thinking_ended_at))
        };
        if let Some((id, started_at, ended_at)) = times {
            self.module.on_event(&Event::Thinking {
                id,
                started_at,
                ended_at,
            });
        }
        let run = self.run();
        // A summary's request counts the history it replaces.
        let counted = match &delta {
            PromptDelta::Usage(usage) => {
                run.usage.merge(*usage);
                matches!(run.kind, Kind::Answer).then_some(run.usage)
            }
            _ => None,
        };
        // Set the context before telling the delta's watchers: the listing
        // they refresh reads the context, and it must not read the old one.
        if let Some(usage) = counted.filter(|usage| usage.reports_a_count()) {
            self.set_context(Some(usage));
        }
        self.module.on_event(&Event::Delta(delta.clone()));
        delta.fold_into(&mut self.run().answer);
        Ok(())
    }

    /// Records the answer or the summary the run starts writing, empty, as
    /// the head. What streams into it from here on is its content.
    async fn open(&mut self) -> Result<(), AgentError> {
        let after = self.head();
        let run = self.run();
        run.open = Some(Open {
            id: Uuid::now_v7(),
            at: Utc::now(),
            thinking_started_at: None,
            thinking_ended_at: None,
        });
        let entry = run.written(State::Writing).expect("it is open");
        let change = Change::Appended {
            entry: &entry,
            after,
        };
        if let Err(err) = self.module.on_change(change).await {
            self.run().open = None;
            return Err(AgentError::Unrecorded(err));
        }
        self.module.on_event(&Event::Recorded);
        Ok(())
    }

    /// Ends what is being written in `state`, and records it so: it joins
    /// the history. Nothing is, if nothing of it came.
    async fn end(&mut self, state: State) -> Result<(), AgentError> {
        let run = self.run();
        if let Some(open) = &mut run.open
            && open.thinking_started_at.is_some()
            && open.thinking_ended_at.is_none()
        {
            open.thinking_ended_at = Some(Utc::now());
        }
        let Some(entry) = run.written(state) else {
            return Ok(());
        };
        run.open = None;
        run.answer.clear();
        self.settle(entry).await
    }

    /// Records what the step done made, and goes on.
    async fn step_done(&mut self) -> Result<(), AgentError> {
        let run = self.run();
        match run.kind {
            Kind::Configure => self.proceed().await,
            Kind::Answer => {
                let calls: Vec<ToolCall> = (run.answer.iter())
                    .filter_map(|block| match block {
                        ContentBlock::ToolCall(call) => Some(call.clone()),
                        _ => None,
                    })
                    .collect();
                self.end(State::Done).await?;
                if calls.is_empty() {
                    self.run().answer_due = false;
                    return self.after_round().await;
                }
                let config = self.config();
                let run = self.run();
                run.step = step::tools(config, calls);
                run.kind = Kind::Tools;
                Ok(())
            }
            Kind::Tools => {
                // Every result of the round is a record of its own by now: a
                // call's result is appended and written into as the call
                // runs, so the round that ends here appends nothing.
                self.run().answer_due = true;
                self.after_round().await
            }
            Kind::Compact => {
                self.set_status(Status::Answering);
                self.proceed().await
            }
        }
    }

    /// Compacts a history that outgrew the context window, or goes on. The
    /// window a piece is folded within is smaller than the window a request
    /// is answered within, and the count is the provider's of an earlier
    /// request: what came after that request has not been counted at all.
    /// The tenth kept back is what stands for it.
    async fn after_round(&mut self) -> Result<(), AgentError> {
        let config = self.config();
        let prompt_tokens = self.run().usage.prompt_tokens();
        let full = (config.compaction.context_window).is_some_and(|window| {
            let room = window.saturating_sub(window / 10);
            prompt_tokens.is_some_and(|tokens| tokens + config.model.max_output_tokens >= room)
        });
        if full {
            self.compact();
            return Ok(());
        }
        self.proceed().await
    }

    /// Takes in what is asked, in order, and answers it; with nothing due,
    /// the run ends.
    async fn proceed(&mut self) -> Result<(), AgentError> {
        while let Some(queued) = self.queue.front().cloned() {
            let ask = queued.ask;
            let compaction = matches!(ask, Ask::Compaction);
            // A compaction waits for what came before it to be answered.
            if compaction && self.run().answer_due {
                break;
            }
            match ask {
                Ask::Prompt(content, meta) => {
                    let prompt = Prompt::new(Role::User, content);
                    self.append(Body::Provider(prompt), meta).await?;
                    self.run().answer_due = true;
                }
                Ask::Compaction => {}
                // The history a boot repaired already carries the turn the
                // daemon was cut off in: resuming it owes the answer the
                // records stand waiting for, and adds nothing to say.
                Ask::Resume => {
                    self.run().answer_due = true;
                }
            }
            self.queue.pop_front();
            self.module.on_event(&Event::TookIn(queued.id));
            if compaction && engine::any_read(&self.history) {
                self.compact();
                return Ok(());
            }
        }
        if !self.run().answer_due {
            self.run = None;
            self.set_status(Status::Idle);
            return Ok(());
        }
        let config = self.config();
        let request = config.request(&self.history);
        let specs = self.run().specs.clone();
        let run = self.run();
        run.usage = Usage::default();
        run.step = step::answer(config, specs, request);
        run.kind = Kind::Answer;
        Ok(())
    }

    /// Starts replacing the history with a summary the model writes of it,
    /// folded a piece at a time so that no single request carries the whole
    /// history: one that outgrew the window would be refused whole, and the
    /// history would never be folded at all.
    fn compact(&mut self) {
        self.set_status(Status::Compacting);
        let config = self.config();
        let specs = self.run().specs.clone();
        let history: Arc<[Entry<M>]> = self.history.clone().into();
        let run = self.run();
        run.usage = Usage::default();
        run.step = step::compact(config, specs, history);
        run.kind = Kind::Compact;
    }

    /// Stops the run in flight, leaving `status`: what it leaves is recorded
    /// first, what it was writing ended cut as far as it got, then the
    /// results of its tool calls, each call they leave out answered as
    /// interrupted; then why it stopped. What the store refuses is left out,
    /// and so is the rest of what the run leaves; why it stopped is still
    /// noted.
    async fn stop(&mut self, status: Status) {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("task stop: {status:?}");
        }
        let Some(mut run) = self.run.take() else {
            return;
        };
        // A thought the stop catches mid-way ends here: the record keeps when
        // it gave way, or its clock would go on walking on a screen with no
        // run behind it.
        if let Some(open) = &mut run.open
            && open.thinking_started_at.is_some()
            && open.thinking_ended_at.is_none()
        {
            open.thinking_ended_at = Some(Utc::now());
        }
        let cut = run.written(State::Cut);
        let Run { step, result, .. } = run;
        drop(step);
        let kept = match cut {
            Some(cut) => self.settle(cut).await.is_ok(),
            None => true,
        };
        // The call that was running when the stop came never answered: its
        // record is settled as interrupted, where it stands.
        if let Some(mut result) = result {
            result.body = Body::Provider(Prompt::tool_results(vec![engine::interrupted(&result)]));
            result.state = State::Done;
            let _ = self.settle(result).await;
        }
        if kept && let Some(owed) = engine::owed(engine::last_prompt(&self.history), Vec::new()) {
            let _ = self.append(Body::Provider(owed), None).await;
        }
        let notice = match &status {
            Status::Interrupted => Some(Notice::Interrupted),
            Status::Failed(message) => Some(Notice::Failed {
                message: message.clone(),
            }),
            _ => None,
        };
        if let Some(notice) = notice {
            let _ = self.append(Body::Notice(notice), None).await;
        }
        self.set_status(status);
    }

    /// Records `body` after the history once the store keeps it, and tells
    /// it. A summary replaces the history.
    async fn append(&mut self, body: Body, meta: Option<M>) -> Result<(), AgentError> {
        self.record(Entry::new(body, meta)).await
    }

    async fn record(&mut self, entry: Entry<M>) -> Result<(), AgentError> {
        let change = Change::Appended {
            entry: &entry,
            after: self.head(),
        };
        self.module
            .on_change(change)
            .await
            .map_err(AgentError::Unrecorded)?;
        self.join(entry);
        Ok(())
    }

    /// Records `entry`, the head being written, as it ended, once the store
    /// keeps it; it joins the history.
    async fn settle(&mut self, entry: Entry<M>) -> Result<(), AgentError> {
        self.module
            .on_change(Change::Rewritten(&entry))
            .await
            .map_err(AgentError::Unrecorded)?;
        self.join(entry);
        Ok(())
    }

    /// Puts `entry`, kept, after the history, and tells it. A summary
    /// written whole replaces the history.
    fn join(&mut self, entry: Entry<M>) {
        if entry.compacts() {
            self.history = vec![entry];
        } else if self.history.last().is_some_and(|head| head.id == entry.id) {
            // The head is the record this one rewrites: a call's result is
            // appended as it starts and settled as it answers. Keep its
            // place. Pushing a second head leaves the opening, with its
            // empty content, beside the finished result, and the model
            // reads that opening as the call's whole answer.
            *self.history.last_mut().expect("a head was matched") = entry;
        } else {
            self.history.push(entry);
        }
        self.set_context(engine::context(&self.history));
        // The listing reads the context after it has heard the record, so
        // this goes out only once the new head and its context are in place.
        self.module.on_event(&Event::Recorded);
    }

    fn set_status(&mut self, status: Status) {
        if *self.status().borrow() != status {
            self.status().send_replace(status.clone());
            self.module.on_event(&Event::Status(status));
        }
    }

    fn set_context(&mut self, context: Option<Usage>) {
        if self.context != context {
            self.context = context;
            self.module.on_event(&Event::Context(self.context));
        }
    }

    fn head(&self) -> Option<uuid::Uuid> {
        self.history.last().map(|entry| entry.id)
    }

    fn run(&mut self) -> &mut Run<M> {
        self.run.as_mut().expect("a run is in flight")
    }

    fn config(&mut self) -> Arc<AgentConfig<M>> {
        self.run().config.clone().expect("the run is configured")
    }
}

/// What the run in flight makes next: `None` once its step is done. Without
/// a run, never.
async fn next<M>(run: &mut Option<Run<M>>) -> Result<Option<Made<M>>, AgentError> {
    let Some(run) = run else {
        return pending().await;
    };
    match AssertUnwindSafe(run.step.next()).catch_unwind().await {
        Ok(made) => made.transpose(),
        Err(_) => Err(AgentError::Panicked),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_core::engine::{BootMode, ChangeRecord, RecoveryAction};
    use ride_std_core::types::ToolCall;

    /// A task over `history` whose store keeps everything and whose
    /// configuration is never asked for: a boot repairs the history before
    /// any run needs either.
    fn task(history: Vec<Entry<()>>) -> Task<()> {
        let mut task = Task::new(history, Box::new(configure), Box::new(()));
        let (status, _) = watch::channel(Status::Idle);
        task.attach(status);
        task
    }

    /// A turn that is never configured: a run in flight for as long as a test
    /// holds it there.
    fn configure() -> futures::future::BoxFuture<'static, Result<Arc<AgentConfig<()>>, String>> {
        Box::pin(futures::future::pending())
    }

    fn answer(text: &str, calls: &[(&str, &str)], state: State) -> Entry<()> {
        let mut content = vec![ContentBlock::Text { text: text.into() }];
        content.extend(calls.iter().map(|(id, name)| {
            ContentBlock::ToolCall(ToolCall {
                id: (*id).to_string(),
                name: (*name).to_string(),
                input: serde_json::Value::Null,
            })
        }));
        let mut entry = Entry::new(Body::Provider(Prompt::new(Role::Assistant, content)), None);
        entry.state = state;
        entry
    }

    fn result(call: &str, text: &str, state: State) -> Entry<()> {
        let mut entry = Entry::new(
            Body::Provider(Prompt::tool_results(vec![ToolResult {
                tool_use_id: call.into(),
                name: "run".into(),
                content: vec![ContentBlock::Text { text: text.into() }],
                is_error: false,
                started_at: None,
                ended_at: None,
            }])),
            None,
        );
        entry.state = state;
        entry
    }

    fn user(text: &str) -> Entry<()> {
        Entry::new(
            Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text { text: text.into() }],
            )),
            None,
        )
    }

    /// The third record of a task whose call was cut off, checked whole: the
    /// state, what the call printed, the note saying why nothing more came,
    /// and the marks that say it was an error that ended.
    fn assert_cut_call(task: &Task<()>, printed: &str) {
        let cut = &task.history[2];
        assert_eq!(cut.state, State::Cut);
        let Body::Provider(prompt) = &cut.body else {
            panic!("the cut record is a prompt");
        };
        let ContentBlock::ToolResult(kept) = &prompt.content[0] else {
            panic!("the cut record is a result");
        };
        assert_eq!(
            kept.content[0],
            ContentBlock::Text {
                text: printed.into(),
            }
        );
        assert!(said(&kept.content[1..]).contains("was running"));
        assert!(kept.is_error);
        assert!(kept.ended_at.is_some());
    }

    fn last_blocks(task: &Task<()>) -> Vec<ContentBlock> {
        match &task.history.last().expect("a record").body {
            Body::Provider(prompt) => prompt.content.clone(),
            other => panic!("the last record is not a prompt: {other:?}"),
        }
    }

    fn said(blocks: &[ContentBlock]) -> String {
        blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn a_reader_repairs_nothing() {
        let mut task = task(vec![user("work"), answer("half", &[], State::Writing)]);
        let before = task.history.clone();
        let action = task.recover_on_boot(BootMode::ReadOnly).await.unwrap();
        assert_eq!(action, RecoveryAction::None);
        assert_eq!(task.history, before);
    }

    #[tokio::test]
    async fn a_settle_ends_the_writing_record_and_notes_the_stop() {
        let mut task = task(vec![user("work"), answer("half", &[], State::Writing)]);
        let action = task
            .recover_on_boot(BootMode::Settle { reason: None })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::None);
        assert_eq!(task.history[1].state, State::Cut);
        assert!(matches!(
            task.history.last().unwrap().body,
            Body::Notice(Notice::Interrupted)
        ));
    }

    #[tokio::test]
    async fn a_take_back_leaves_the_turns_no_client_asked_for_in_the_queue() {
        let mut task = task(vec![user("work")]);
        // A resume and a compaction are asked for by the conversation itself:
        // their ids are not on any client's list, and a take-back that named
        // every queued turn it does not know would drop them.
        task.send(Ask::Resume, Some(Uuid::now_v7()), true)
            .expect("a resume is taken");
        let queued: Vec<Uuid> = (task.queue.iter()).map(|queued| queued.id).collect();
        assert_eq!(queued.len(), 1, "{:?}", task.queue);
        task.command(Command::RetainInbox(
            queued.iter().copied().filter(|_| false).collect(),
        ))
        .await;
        assert_eq!(
            task.queue
                .iter()
                .map(|queued| queued.id)
                .collect::<Vec<_>>(),
            queued,
            "a take-back keeps what no client left"
        );
    }

    #[tokio::test]
    async fn a_person_s_stop_answers_the_calls_it_left_with_why_they_did_not_run() {
        let mut task = task(vec![
            user("work"),
            answer("running two", &[("a", "run"), ("b", "run")], State::Done),
        ]);
        // Nothing is in flight: a stop with a round owed is a stop that ends
        // the paused turn.
        let (reply, asked) = tokio::sync::oneshot::channel();
        task.command(Command::Interrupt(reply)).await;
        assert!(!asked.await.unwrap(), "no run was in flight to interrupt");
        // The calls the round never reached are answered as what they were: a
        // stop a person asked for, not a daemon that went away.
        let words: String = task
            .history
            .iter()
            .rev()
            .find_map(|entry| match &entry.body {
                Body::Provider(prompt) if prompt.role == Role::ToolResult => Some(
                    (prompt.content.iter())
                        .filter_map(|block| match block {
                            ContentBlock::ToolResult(result) => Some(result.content.clone()),
                            _ => None,
                        })
                        .flatten()
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .map(|blocks| said(&blocks))
            .expect("the round's results");
        assert!(
            words.contains("the loop ended before it finished"),
            "a person's stop says what it was: {words}"
        );
        assert!(
            !words.contains("daemon restarted"),
            "and never blames a restart that did not happen: {words}"
        );
    }

    #[tokio::test]
    async fn a_breaker_that_stops_a_tool_ends_it_with_what_it_printed() {
        let mut task = task(vec![
            user("work"),
            answer("running", &[("a", "run")], State::Done),
            result("a", "half the output", State::Writing),
        ]);
        let reason = "auto-recovery paused after 3 restarts within 5 minutes";
        let action = task
            .recover_on_boot(BootMode::Settle {
                reason: Some(reason.into()),
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::None);
        // The call the process died under is closed the way any cut is: what
        // it printed stands, and the note says why nothing more came. A
        // record left as the empty opening it started as would read as a call
        // that answered with nothing.
        assert_cut_call(&task, "half the output");
        // And what stopped it is written down, where a person reads it.
        let Body::Notice(Notice::Failed { message }) = &task.history.last().unwrap().body else {
            panic!("a breaker's stop is noted as a failure: {:?}", task.history);
        };
        assert_eq!(message, reason);
    }

    #[tokio::test]
    async fn a_settle_that_is_not_a_breaker_notes_an_interruption() {
        let mut task = task(vec![user("work"), answer("half", &[], State::Writing)]);
        task.recover_on_boot(BootMode::Settle { reason: None })
            .await
            .unwrap();
        assert!(
            matches!(
                task.history.last().unwrap().body,
                Body::Notice(Notice::Interrupted)
            ),
            "{:?}",
            task.history
        );
    }

    #[tokio::test]
    async fn a_breaker_that_stops_a_thinking_answer_ends_its_clock() {
        let mut thinking = answer("mid-thought", &[], State::Writing);
        thinking.thinking_started_at = Some(Utc::now());
        let mut task = task(vec![user("work"), thinking]);
        let reason = "auto-recovery paused after 3 restarts within 5 minutes";
        task.recover_on_boot(BootMode::Settle {
            reason: Some(reason.into()),
        })
        .await
        .unwrap();
        // The thought the process died in ends where the record ends: left
        // open, its clock walks on with no run behind it, and the screen
        // counts a minute it never spent.
        let cut = &task.history[1];
        assert_eq!(cut.state, State::Cut);
        assert!(
            cut.thinking_started_at.is_some(),
            "the record was thinking: {cut:?}"
        );
        assert!(
            cut.thinking_ended_at.is_some(),
            "and the stop ends that thought: {cut:?}"
        );
    }

    #[tokio::test]
    async fn a_breaker_that_stops_nothing_written_still_says_why() {
        // Three crashes can all land between taking a turn in and its first
        // word: nothing was being written, and the history still has to carry
        // what stopped the run.
        let mut task = task(vec![user("work")]);
        let reason = "auto-recovery paused after 3 restarts within 5 minutes";
        task.recover_on_boot(BootMode::Settle {
            reason: Some(reason.into()),
        })
        .await
        .unwrap();
        let Body::Notice(Notice::Failed { message }) = &task.history.last().unwrap().body else {
            panic!("a breaker's stop is noted: {:?}", task.history);
        };
        assert_eq!(message, reason);
        assert!(
            !task
                .history
                .iter()
                .any(|entry| matches!(entry.body, Body::Notice(Notice::Interrupted))),
            "and notes no interruption nobody made: {:?}",
            task.history
        );
    }

    #[tokio::test]
    async fn a_stop_that_is_not_a_breaker_notes_nothing_with_nothing_to_end() {
        // The same shape without the breaker: nothing was being written, so
        // nothing was interrupted, and a notice here would be a record of a
        // stop that did not happen.
        let mut task = task(vec![user("work")]);
        let before = task.history.clone();
        task.recover_on_boot(BootMode::Settle { reason: None })
            .await
            .unwrap();
        assert_eq!(task.history, before, "nothing was noted");
    }

    #[tokio::test]
    async fn a_tool_the_daemon_died_under_keeps_its_output_and_says_it_was_cut() {
        let mut task = task(vec![
            user("work"),
            answer("running", &[("a", "run"), ("b", "run")], State::Done),
            result("a", "half the output", State::Writing),
        ]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        // The call's own record: what it printed stands, and the note says
        // why nothing more came.
        assert_cut_call(&task, "half the output");
        // The call its round never reached is answered as not run.
        let owed = last_blocks(&task);
        let ContentBlock::ToolResult(unrun) = &owed[0] else {
            panic!("the second call is answered with a result");
        };
        assert_eq!(unrun.tool_use_id, "b");
        assert!(said(&unrun.content).contains("did not execute"), "{owed:?}");
    }

    #[tokio::test]
    async fn an_answer_cut_off_before_its_first_word_is_not_asked_to_go_on() {
        // The record is the one a run opens as it starts writing — empty, and
        // therefore read by nobody — so once it is cut the model reads the
        // prompt that asked for it and nothing else.
        let mut opened = Entry::new(
            Body::Provider(Prompt::new(Role::Assistant, Vec::new())),
            None,
        );
        opened.state = State::Writing;
        let mut task = task(vec![user("work"), opened]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        assert_eq!(task.history[1].state, State::Cut);
        // The turn goes on from what asked for it: a line saying "go on"
        // here would follow the user's own turn with another, and a request
        // may not carry two of the same side in a row.
        let last = engine::last_prompt(&task.history).expect("a prompt to go on from");
        assert_eq!(last.role, Role::User, "{:?}", task.history);
        assert!(
            said(&last.content).contains("work"),
            "the turn goes on from what asked for it: {:?}",
            last.content
        );
        assert_eq!(task.history.len(), 2, "{:?}", task.history);
    }

    #[tokio::test]
    async fn an_answer_cut_short_goes_on_from_where_it_stopped() {
        let mut task = task(vec![
            user("work"),
            answer("half an answer", &[], State::Writing),
        ]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        assert_eq!(task.history[1].state, State::Cut);
        // A request may not end on the model's own turn: the turn goes on
        // from a line saying where to pick up.
        let Body::Provider(asked) = &task.history.last().unwrap().body else {
            panic!("a prompt asks the answer to go on");
        };
        assert_eq!(asked.role, Role::User);
        assert!(said(&asked.content).contains("continue from where you left off"));
    }

    #[tokio::test]
    async fn an_answer_cut_short_with_unrun_calls_answers_them_instead() {
        let mut task = task(vec![
            user("work"),
            answer("running two", &[("a", "run"), ("b", "run")], State::Writing),
        ]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        // Both calls are owed, and the round asks for them without a line
        // asking it to go on: results are what an answer goes on from.
        let Body::Provider(owed) = &task.history.last().unwrap().body else {
            panic!("a round of results");
        };
        assert_eq!(owed.role, Role::ToolResult);
        assert_eq!(owed.content.len(), 2);
    }

    #[tokio::test]
    async fn a_summary_the_process_died_under_is_folded_again() {
        let mut entry = Entry::new(
            Body::Compaction(ride_std_core::engine::Compaction::of(vec![
                ContentBlock::Text {
                    text: "half a summary".into(),
                },
            ])),
            None,
        );
        entry.state = State::Writing;
        let mut task = task(vec![user("work"), entry]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: true,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeCompacting);
        assert_eq!(task.history[1].state, State::Cut);
    }

    #[tokio::test]
    async fn a_turn_taken_in_but_never_answered_is_answered() {
        let mut task = task(vec![user("work")]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        assert_eq!(task.history.len(), 1);
    }

    #[tokio::test]
    async fn a_round_of_results_waiting_for_an_answer_is_answered() {
        let mut task = task(vec![
            user("work"),
            answer("running", &[("a", "run")], State::Done),
            result("a", "done", State::Done),
        ]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeAnswering);
        assert_eq!(task.history.len(), 3);
    }

    #[tokio::test]
    async fn an_empty_history_has_nothing_to_resume() {
        let mut task = task(Vec::new());
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: false,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::None);
    }

    #[tokio::test]
    async fn a_round_of_results_with_the_summary_flag_still_folds_again() {
        let mut task = task(vec![
            user("work"),
            answer("running", &[("a", "run")], State::Done),
            result("a", "done", State::Done),
        ]);
        let action = task
            .recover_on_boot(BootMode::Recover {
                was_compacting: true,
            })
            .await
            .unwrap();
        assert_eq!(action, RecoveryAction::ResumeCompacting);
    }

    /// What the store was asked to keep, and what the module was told: enough
    /// to say whether a teardown wrote anything of a stop.
    #[derive(Clone, Default)]
    struct Told {
        records: Vec<Entry<()>>,
        events: Vec<Event>,
    }

    #[derive(Clone, Default)]
    struct Kept(Arc<std::sync::Mutex<Told>>);

    impl Kept {
        fn told(&self) -> Told {
            self.0.lock().unwrap().clone()
        }
    }

    impl Module<()> for Kept {
        fn on_change<'a>(
            &'a mut self,
            change: Change<'a, ()>,
        ) -> futures::future::BoxFuture<'a, Result<(), String>> {
            let kept = self.clone();
            let owned = ChangeRecord::from(change);
            Box::pin(async move {
                let record = match owned {
                    ChangeRecord::Appended { entry, .. } | ChangeRecord::Rewritten { entry } => {
                        entry
                    }
                };
                kept.0.lock().unwrap().records.push(record);
                Ok(())
            })
        }

        fn on_event(&mut self, event: &Event) {
            self.0.lock().unwrap().events.push(event.clone());
        }
    }

    #[tokio::test]
    async fn a_teardown_leaves_the_document_saying_the_run_was_answering() {
        let kept = Kept::default();
        let mut task = Task::new(
            vec![user("work"), answer("half", &[], State::Writing)],
            Box::new(configure),
            Box::new(kept.clone()),
        );
        let (status, _) = watch::channel(Status::Answering);
        task.attach(status);
        // A run in flight: the one a teardown must not write a stop over.
        task.start();
        // The module's channel closes the way `teardown` closes it: every
        // handle dropped, and nothing a person asked.
        let (_commands, asked) = tokio::sync::mpsc::unbounded_channel::<Command<()>>();
        drop(_commands);
        task.serve(asked).await;
        let Told { records, events } = kept.told();
        assert!(
            records.is_empty(),
            "a teardown keeps no record: {records:?}"
        );
        assert!(
            events.iter().any(|event| matches!(event, Event::Detached)),
            "the workspace is told the module went: {events:?}"
        );
        assert!(
            !events.iter().any(|event| matches!(event, Event::Status(_))),
            "no status is told, so the document keeps `answering`: {events:?}"
        );
    }

    #[tokio::test]
    async fn a_close_a_person_asked_for_still_ends_the_run_as_interrupted() {
        let kept = Kept::default();
        let mut task = Task::new(
            vec![user("work"), answer("half", &[], State::Writing)],
            Box::new(configure),
            Box::new(kept.clone()),
        );
        let (status, _) = watch::channel(Status::Answering);
        task.attach(status);
        // A run in flight: what a person's close has something to end.
        task.start();
        let (commands, asked) = tokio::sync::mpsc::unbounded_channel::<Command<()>>();
        let closing = tokio::spawn(task.serve(asked));
        let (done, mut closed) = tokio::sync::oneshot::channel();
        commands.send(Command::Close(done)).unwrap();
        let _ = (&mut closed).await;
        drop(commands);
        closing.await.unwrap();
        let Told { records, events } = kept.told();
        assert!(
            records
                .iter()
                .any(|entry| matches!(entry.body, Body::Notice(Notice::Interrupted))),
            "a close notes the stop: {records:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Status(Status::Interrupted))),
            "and tells it: {events:?}"
        );
    }

    #[tokio::test]
    async fn a_resume_queues_nothing_and_is_not_refused_by_a_run() {
        let mut task = task(vec![user("work")]);
        task.start();
        let id = task
            .send(Ask::Resume, Some(Uuid::now_v7()), true)
            .expect("a resume is taken");
        assert!(task.queue.is_empty(), "a resume queues nothing");
        assert_eq!(task.send(Ask::Resume, Some(id), true).unwrap(), id);
    }
}
