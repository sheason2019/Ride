//! The agent's task. A run goes step by step: it is configured, takes in
//! what is asked, in order, compacting where a compaction is, answers, and
//! runs the tool calls the answer makes, one after another. It goes on while
//! prompts arrive or tool results await an answer, and leaves the agent idle.
//! What a step makes is the task's own as it comes, and joins the history
//! once the store has kept it; so a stop loses none of it. An answer or a
//! summary is kept from its first increment on, as the head being written,
//! so a process that ends meanwhile loses at most its last second.

use super::step::{self, Made, Step};
use super::{AgentConfig, Command, Status, View};
use crate::entry::{self, Body, Compaction, Entry, Notice, State};
use crate::error::AgentError;
use crate::event::{Ask, Change, Event, Queued};
use crate::slot::{Observer, Store};
use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, pending};
use futures::{FutureExt, StreamExt};
use ride_ai::{ContentBlock, Prompt, PromptDelta, Role, ToolCall, ToolResult, Usage};
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;
use uuid::Uuid;

/// What a run is configured from, as it starts.
pub(super) type Configure<M> =
    Box<dyn Fn() -> BoxFuture<'static, Result<Arc<AgentConfig<M>>, String>> + Send>;

pub(super) struct Task<M> {
    /// From the last compaction on.
    history: Vec<Entry<M>>,
    /// Oldest first, each with the id its send gave it.
    queue: VecDeque<Queued<M>>,
    /// Cues to append without starting a run, once no run is in flight.
    notes: VecDeque<Body>,
    /// Busy exactly while a run is in flight.
    status: watch::Sender<Status>,
    /// What the provider last counted of the history: the answer being
    /// written's request as it is reported, or else the last answer's.
    context: watch::Sender<Option<Usage>>,
    /// Whether nothing more is sent or reset.
    closed: bool,
    configure: Configure<M>,
    store: Box<dyn Store<M>>,
    observer: Box<dyn Observer<M>>,
    run: Option<Run<M>>,
}

/// The run in flight.
struct Run<M> {
    /// What it runs with, once configured.
    config: Option<Arc<AgentConfig<M>>>,
    /// `config.tools` as the model sees them, in their order.
    specs: Arc<[ride_ai::Tool]>,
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
    fn written(&self, state: State) -> Option<Entry<M>> {
        let open = self.open.as_ref()?;
        let body = match self.kind {
            Kind::Compact => Body::Compaction(Compaction::of(self.answer.clone())),
            _ => Body::Provider(Prompt::new(Role::Assistant, self.answer.clone())),
        };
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
    pub(super) fn new(
        history: Vec<Entry<M>>,
        configure: Configure<M>,
        store: Box<dyn Store<M>>,
        observer: Box<dyn Observer<M>>,
        status: watch::Sender<Status>,
        context: watch::Sender<Option<Usage>>,
    ) -> Self {
        context.send_replace(entry::context(&history));
        Self {
            history,
            queue: VecDeque::new(),
            notes: VecDeque::new(),
            status,
            context,
            closed: false,
            configure,
            store,
            observer,
            run: None,
        }
    }

    /// Takes what is asked of the agent and what its run makes, one at a
    /// time, until every handle is gone; then stops the run in flight.
    pub(super) async fn serve(mut self, mut commands: UnboundedReceiver<Command<M>>) {
        loop {
            self.note_queued().await;
            if *self.status.borrow() == Status::Idle && !self.queue.is_empty() {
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
        self.stop(Status::Interrupted).await;
    }

    /// Appends the cues a run deferred, now that none is in flight and no
    /// tool result is owed: a cue never comes between a call and its result.
    async fn note_queued(&mut self) {
        if self.run.is_some() || self.owes() {
            return;
        }
        while let Some(body) = self.notes.pop_front() {
            if self.append(body, None).await.is_err() {
                break;
            }
        }
    }

    /// Whether the history leaves a tool call unanswered.
    fn owes(&self) -> bool {
        entry::owed(entry::last_prompt(&self.history), Vec::new()).is_some()
    }

    /// Settles what a run cut off with its process left: the answer or the
    /// summary it was writing ends cut, as interrupted. Then the tool calls
    /// the history leaves unanswered are answered, but `waiting`: one left
    /// for a result still to come, as a question the user answers does.
    pub(super) async fn recover(&mut self, waiting: Option<&str>) -> Result<(), AgentError> {
        if (self.history.last()).is_some_and(|entry| entry.state == State::Writing) {
            let mut cut = self.history.pop().expect("the history has a head");
            // A thought already going when the process left ends here: left
            // open, its clock would walk on with no run behind it.
            if cut.thinking_started_at.is_some() && cut.thinking_ended_at.is_none() {
                cut.thinking_ended_at = Some(Utc::now());
            }
            cut.state = State::Cut;
            self.settle(cut).await?;
            self.append(Body::Notice(Notice::Interrupted), None).await?;
        }
        match waiting {
            Some(_) => Ok(()),
            None => self.answer_owed().await,
        }
    }

    /// Answers, as interrupted, the tool calls the history leaves
    /// unanswered.
    async fn answer_owed(&mut self) -> Result<(), AgentError> {
        let owed = entry::owed(entry::last_prompt(&self.history), Vec::new());
        match owed {
            Some(owed) => self.append(Body::Provider(owed), None).await,
            None => Ok(()),
        }
    }

    /// The same for an interrupt, which also ends the paused turn: whether
    /// there was a call to settle.
    async fn settle_owed(&mut self) -> bool {
        match entry::owed(entry::last_prompt(&self.history), Vec::new()) {
            Some(owed) => self.append(Body::Provider(owed), None).await.is_ok(),
            None => false,
        }
    }

    /// Gives `results` to their calls, answers the calls the history leaves
    /// out as interrupted, and goes on answering.
    async fn resume(&mut self, results: Vec<ToolResult>) -> Result<(), AgentError> {
        if self.closed {
            return Err(AgentError::Closed);
        }
        if self.run.is_some() {
            return Err(AgentError::Busy);
        }
        let owed = entry::owed(entry::last_prompt(&self.history), results)
            .ok_or(AgentError::NothingOwed)?;
        self.append(Body::Provider(owed), None).await?;
        self.start_answering();
        Ok(())
    }

    async fn command(&mut self, command: Command<M>) {
        match command {
            Command::Send(ask, as_id, reply) => {
                let _ = reply.send(self.send(ask, as_id));
            }
            Command::Interrupt(reply) => {
                let running = self.run.is_some();
                if running {
                    self.stop(Status::Interrupted).await;
                } else if self.settle_owed().await {
                    let _ = self.append(Body::Notice(Notice::Interrupted), None).await;
                    self.set_status(Status::Interrupted);
                }
                let _ = reply.send(running);
            }
            Command::Withdraw(reply) => {
                let withdrawn = self.queue.pop_back().map(|queued| (queued.id, queued.ask));
                if let Some((id, _)) = &withdrawn {
                    // The take-in that takes an entry out of the document will
                    // never come for a taken-back one: the observer hears the
                    // id, so its write removes the entry in this one's place.
                    self.observer.observe(&Event::Withdrew(*id));
                }
                let _ = reply.send(withdrawn.map(|(_, ask)| ask));
            }
            Command::Resume(results, reply) => {
                let _ = reply.send(self.resume(results).await);
            }
            Command::Note(body, reply) => {
                let result = if self.closed {
                    Err(AgentError::Closed)
                } else if self.run.is_some() || !self.notes.is_empty() || self.owes() {
                    self.notes.push_back(body);
                    Ok(())
                } else {
                    self.append(body, None).await
                };
                let _ = reply.send(result);
            }
            Command::Inspect(inspect) => {
                let status = self.status.borrow().clone();
                let writing = (self.run.as_ref()).and_then(|run| run.written(State::Writing));
                inspect(&View {
                    history: &self.history,
                    writing: writing.as_ref(),
                    queue: &self.queue,
                    status: &status,
                });
            }
            Command::Close(reply) => {
                self.closed = true;
                self.stop(Status::Interrupted).await;
                let _ = reply.send(());
            }
        }
    }

    fn send(&mut self, ask: Ask<M>, as_id: Option<Uuid>) -> Result<Uuid, AgentError> {
        if self.closed {
            return Err(AgentError::Closed);
        }
        let id = as_id.unwrap_or_else(|| Uuid::now_v7());
        // 为什么：consume_inbox 的两个入口（流与 serve_inboxes 周期）可能在
        // mark_taken 落盘前并发到达，队列幂等是最后一道防线。同 id 的消息
        // 只排一次；已在排的当作再次发送的同一封，直接回它的 id。
        if self.queue.iter().any(|queued| queued.id == id) {
            return Ok(id);
        }
        self.queue.push_back(Queued {
            id,
            ask: ask.clone(),
        });
        self.observer.observe(&Event::Queued(ask));
        let stopped = self.status.borrow().stopped();
        if stopped {
            self.set_status(Status::Idle);
        }
        Ok(id)
    }

    fn start(&mut self) {
        self.start_with(false);
    }

    /// Starts a run that answers the history as it is.
    fn start_answering(&mut self) {
        self.start_with(true);
    }

    fn start_with(&mut self, answer_due: bool) {
        self.set_status(Status::Answering);
        self.run = Some(Run {
            config: None,
            specs: Vec::new().into(),
            kind: Kind::Configure,
            step: step::configure((self.configure)()),
            answer: Vec::new(),
            open: None,
            result: None,
            usage: Usage::default(),
            answer_due,
        });
    }

    /// Takes what the run made: one more piece of its step, the step done,
    /// or why the run fails.
    async fn made(&mut self, made: Result<Option<Made<M>>, AgentError>) {
        let done = match made {
            Ok(Some(made)) => self.take(made).await,
            Ok(None) => self.step_done().await,
            Err(err) => Err(err),
        };
        if let Err(err) = done {
            self.stop(Status::Failed(err.to_string())).await;
        }
    }

    async fn take(&mut self, made: Made<M>) -> Result<(), AgentError> {
        match made {
            Made::Configured(config) => {
                let run = self.run();
                run.specs = config.tools.iter().map(|tool| tool.spec()).collect();
                run.config = Some(config);
            }
            Made::Delta(delta) => return self.delta(delta).await,
            Made::ToolStarted {
                tool_use_id,
                at,
                call,
            } => {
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
                self.observer.observe(&Event::ToolStarted {
                    tool_use_id,
                    at,
                    call,
                });
            }
            Made::ToolDone(result) => {
                // The record the call opened is settled with what the call
                // answered: the place it stands at is the whole of it, and
                // the call's result is that place from here on.
                if let Some(mut open) = self.run().result.take() {
                    open.body = Body::Provider(Prompt::tool_results(vec![result.clone()]));
                    open.state = State::Done;
                    self.settle(open).await?;
                }
                self.observer.observe(&Event::ToolDone(result.clone()));
            }
        }
        Ok(())
    }

    /// Folds `delta` into what is being written, kept from the first one on.
    async fn delta(&mut self, delta: PromptDelta) -> Result<(), AgentError> {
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
            self.observer.observe(&Event::Thinking {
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
        self.observer.observe(&Event::Delta(delta.clone()));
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
        if let Err(err) = self.store.record(change).await {
            self.run().open = None;
            return Err(AgentError::Unrecorded(err));
        }
        self.observer.observe(&Event::Recorded { entry, after });
        Ok(())
    }

    /// Ends what is being written in `state`, and records it so: it joins
    /// the history. Nothing is, if nothing of it came.
    async fn end(&mut self, state: State) -> Result<(), AgentError> {
        let run = self.run();
        if let Some(open) = &mut run.open {
            if open.thinking_started_at.is_some() && open.thinking_ended_at.is_none() {
                open.thinking_ended_at = Some(Utc::now());
            }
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
                run.step = step::tools(config, run.specs.clone(), calls);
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
                if Compaction::of(run.answer.clone()).content.is_empty() {
                    return Err(AgentError::EmptySummary);
                }
                self.end(State::Done).await?;
                self.set_status(Status::Answering);
                self.proceed().await
            }
        }
    }

    /// Compacts a history that outgrew the context window, or goes on.
    async fn after_round(&mut self) -> Result<(), AgentError> {
        let config = self.config();
        let prompt_tokens = self.run().usage.prompt_tokens();
        let full = (config.compaction.context_window).is_some_and(|window| {
            prompt_tokens.is_some_and(|tokens| tokens + config.model.max_output_tokens >= window)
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
                Ask::Control(control) => {
                    self.append(Body::Control(control), None).await?;
                    self.run().answer_due = true;
                }
                Ask::Compaction => {}
            }
            self.queue.pop_front();
            self.observer.observe(&Event::TookIn(queued.id));
            if compaction && entry::any_read(&self.history) {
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
    /// streamed like an answer.
    fn compact(&mut self) {
        self.set_status(Status::Compacting);
        let config = self.config();
        let mut request = config.request(&self.history);
        // The host's render preserves provider-specific tool structure. Put
        // anchors inside tool results rather than adding bare tool messages.
        let offset = usize::from(config.system_prompt.is_some());
        for (prompt, entry) in request[offset..].iter_mut().zip(
            self.history
                .iter()
                .filter(|entry| (config.render)(entry).is_some()),
        ) {
            mark_prompt(prompt, entry);
        }
        request.push(Prompt::new(
            Role::User,
            vec![ContentBlock::Text {
                text: config.compaction.instructions.clone(),
            }],
        ));
        // The tools go along: a history with tool calls in it is refused
        // without them.
        let specs = self.run().specs.clone();
        let run = self.run();
        run.usage = Usage::default();
        run.step = step::answer(config, specs, request);
        run.kind = Kind::Compact;
    }

    /// Stops the run in flight, leaving `status`: what it leaves is recorded
    /// first, what it was writing ended cut as far as it got, then the
    /// results of its tool calls, each call they leave out answered as
    /// interrupted; then why it stopped. What the store refuses is left out,
    /// and so is the rest of what the run leaves; why it stopped is still
    /// noted.
    async fn stop(&mut self, status: Status) {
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
            result.body = Body::Provider(Prompt::tool_results(vec![entry::interrupted(&result)]));
            result.state = State::Done;
            let _ = self.settle(result).await;
        }
        if kept && let Some(owed) = entry::owed(entry::last_prompt(&self.history), Vec::new()) {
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
        self.store
            .record(change)
            .await
            .map_err(AgentError::Unrecorded)?;
        self.join(entry);
        Ok(())
    }

    /// Records `entry`, the head being written, as it ended, once the store
    /// keeps it; it joins the history.
    async fn settle(&mut self, entry: Entry<M>) -> Result<(), AgentError> {
        self.store
            .record(Change::Rewritten(&entry))
            .await
            .map_err(AgentError::Unrecorded)?;
        self.join(entry);
        Ok(())
    }

    /// Puts `entry`, kept, after the history, and tells it. A summary
    /// written whole replaces the history.
    fn join(&mut self, entry: Entry<M>) {
        let mut after = self.head();
        if entry.compacts() {
            self.history = vec![entry.clone()];
        } else if self.history.last().is_some_and(|head| head.id == entry.id) {
            // The head is the record this one rewrites: a call's result is
            // appended as it starts and settled as it answers. Keep its
            // place. Pushing a second head leaves the opening, with its
            // empty content, beside the finished result, and the model
            // reads that opening as the call's whole answer.
            after = self
                .history
                .len()
                .checked_sub(2)
                .and_then(|at| self.history.get(at))
                .map(|parent| parent.id);
            *self.history.last_mut().expect("a head was matched") = entry.clone();
        } else {
            self.history.push(entry.clone());
        }
        self.set_context(entry::context(&self.history));
        // The listing reads the context after it has heard the record, so
        // this goes out only once the new head and its context are in place.
        self.observer.observe(&Event::Recorded { entry, after });
    }

    fn set_status(&mut self, status: Status) {
        if *self.status.borrow() != status {
            self.status.send_replace(status.clone());
            self.observer.observe(&Event::Status(status));
        }
    }

    fn set_context(&mut self, context: Option<Usage>) {
        if *self.context.borrow() != context {
            self.context.send_replace(context);
            self.observer.observe(&Event::Context(context));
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

/// Annotate only the copy sent to compact, preserving the stored prompt and
/// provider-specific tool/ signed-thinking structure.
fn mark_prompt<M>(prompt: &mut Prompt, entry: &Entry<M>) {
    let kind = if matches!(entry.body, Body::Compaction(_)) {
        "checkpoint"
    } else {
        "original"
    };
    let begin = ContentBlock::Text {
        text: format!(
            "BEGIN PROMPT [record:{}] kind={kind} at={}",
            entry.id,
            entry.at.to_rfc3339()
        ),
    };
    let end = ContentBlock::Text {
        text: format!("END PROMPT [record:{}]", entry.id),
    };
    if prompt.role == Role::ToolResult {
        if let Some(ContentBlock::ToolResult(first)) = prompt.content.first_mut() {
            first.content.insert(0, begin);
        }
        if let Some(ContentBlock::ToolResult(last)) = prompt.content.last_mut() {
            last.content.push(end);
        }
    } else {
        // Signed thinking must remain first for providers enforcing it.
        let start = prompt
            .content
            .iter()
            .take_while(|block| matches!(block, ContentBlock::Thinking(_)))
            .count();
        prompt.content.insert(start, begin);
        prompt.content.push(end);
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    #[test]
    fn boundaries_are_only_added_to_the_compaction_copy() {
        let entry = Entry::<()>::new(
            Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text {
                    text: "original".into(),
                }],
            )),
            None,
        );
        let mut prompt = crate::entry::render(&entry).unwrap();
        mark_prompt(&mut prompt, &entry);
        assert!(
            matches!(&prompt.content[0], ContentBlock::Text { text } if text.contains(&format!("BEGIN PROMPT [record:{}]", entry.id)))
        );
        assert!(
            matches!(&prompt.content[2], ContentBlock::Text { text } if text.contains("END PROMPT"))
        );
        assert_eq!(crate::entry::render(&entry).unwrap().content.len(), 1);
        let results = vec![ToolResult {
            tool_use_id: "call".into(),
            name: "tool".into(),
            content: vec![ContentBlock::Text {
                text: "result".into(),
            }],
            is_error: false,
            ..Default::default()
        }];
        let entry = Entry::<()>::new(Body::Provider(Prompt::tool_results(results)), None);
        let mut prompt = crate::entry::render(&entry).unwrap();
        mark_prompt(&mut prompt, &entry);
        assert_eq!(prompt.content.len(), 1);
        assert!(
            matches!(&prompt.content[0], ContentBlock::ToolResult(result) if result.content.len() == 3)
        );
    }
}

#[cfg(test)]
mod join_tests {
    use super::*;

    #[test]
    fn a_settled_record_keeps_its_place_in_the_history() {
        let (status, _statuses) = watch::channel(Status::Idle);
        let (context, _contexts) = watch::channel::<Option<Usage>>(None);
        let configure: Configure<()> = Box::new(|| {
            async { Err::<Arc<AgentConfig<()>>, String>("unused".to_string()) }.boxed()
        });
        let mut task = Task::new(
            vec![],
            configure,
            Box::new(()),
            Box::new(()),
            status,
            context,
        );

        // A call's result is appended as it starts, with empty content, and
        // settled with the answer once it returns. Both are the same record.
        let mut opening = Entry::new(
            Body::Provider(Prompt::tool_results(vec![ToolResult {
                tool_use_id: "call-1".into(),
                name: "bash".into(),
                content: Vec::new(),
                ..Default::default()
            }])),
            None,
        );
        opening.state = State::Writing;
        let id = opening.id;
        task.join(opening.clone());
        assert_eq!(task.history.len(), 1, "the opening joined the history");

        let mut settled = opening;
        settled.body = Body::Provider(Prompt::tool_results(vec![ToolResult {
            tool_use_id: "call-1".into(),
            name: "bash".into(),
            content: vec![ContentBlock::Text {
                text: "the answer".into(),
            }],
            ..Default::default()
        }]));
        settled.state = State::Done;
        task.join(settled);

        assert_eq!(
            task.history.len(),
            1,
            "a settle rewrites the head, rather than leaving a second record beside it"
        );
        let head = &task.history[0];
        assert_eq!(head.id, id);
        assert_eq!(head.state, State::Done);
        let Body::Provider(prompt) = &head.body else {
            panic!("the head is a provider prompt");
        };
        let [ContentBlock::ToolResult(result)] = &prompt.content[..] else {
            panic!("the head is a tool result");
        };
        assert_eq!(
            result.content.len(),
            1,
            "the model reads the finished result, not the empty opening"
        );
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
