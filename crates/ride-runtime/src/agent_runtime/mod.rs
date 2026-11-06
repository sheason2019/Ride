//! One agent, from its first use until it is deleted: what is written about
//! it, the [`ride_agent::Agent`] it runs as, how what it does is written down
//! in its [`History`], what it runs on, and who watches it.
//!
//! Only what the agent settles is written: a prompt it took in, an answer, the
//! answers to its tool calls, a compaction, and how a run that stopped early
//! ended. An answer or a compaction is written as it starts, rewritten at most
//! once a second as it goes, and once more as it ends; a daemon that stops
//! meanwhile leaves it to end cut, as interrupted, the next time the agent
//! runs. Increments and statuses are only passed on.
//!
//! A prompt is queued in the agent alone, with its sender, and is written
//! into the history once the agent takes it in. A prompt not taken in stays
//! queued through a run that stopped early, until the agent is asked for
//! something again; deleting the agent or a restart drops it.
//!
//! A question is live in memory while its run is: an `ask_user` call a
//! process left unanswered is read back from the history when the agent
//! opens, and its answer goes on from the call.
//!
//! The agent hands each record to its journal before the record takes
//! effect, so what the agent holds is never ahead of what is written.

mod conversation;
mod history;
mod journal;
mod live;
mod memory;
mod prompt;
mod prompts;
mod settings;

pub(crate) use prompts::WORKER_MEDIA;

pub use conversation::{Conversation, InboxEntry, version_text};
pub use history::{History, Spent};
pub use live::{COMMANDS, DelegateTask, EFFORT, LiveState, MODEL, STATUS, ToolOutput};
pub use memory::MemoryRead;
pub use prompt::prompt_blocks;
pub use prompt::{
    Compaction, Control, ControlAction, Notice, Prompt, Sender, SenderInfo, State, narrator_control,
};
pub use settings::Settings;

use crate::ask::{AskAnswer, AskQuestion, UserQuestion};
use crate::error::RideError;
use crate::ride::Ride;
use crate::store::model::{self, agents};
use crate::store::{AGENT, Store};
use crate::tools::{Caller, Offered, ToolOutputDelta};
use chrono::{DateTime, Utc};
use journal::{Journal, Watchers};
use ride_agent::{
    Agent, AgentConfig, AgentError, Ask, CompactionConfig, PlaceImage, ResolveImage, Status,
};
use ride_ai::{ContentBlock, Effort, PromptDelta, ToolResult, Usage};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

/// How many updates a watcher of one agent may fall behind before it misses
/// some.
const UPDATES: usize = 1024;

/// What happens to one agent, in the order it happens. What it does with it
/// is the watcher's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentRuntimeEvent {
    /// Something joined the agent's inbox.
    Queued(InboxItem),
    /// The oldest of the agent's inbox, the one `id` names, was taken in. A
    /// prompt is recorded first. The id is the one the item's send gave it,
    /// so a watcher waits for its own take-in rather than the first one
    /// heard.
    TookIn(String),
    /// The inbox entry the id names was taken back, never to be taken in.
    Withdrew(String),
    /// An increment of the answer being written. It ends once the answer is
    /// recorded.
    PromptDelta(PromptDelta),
    /// An increment of what the tool call `tool_use_id` prints. It ends once
    /// the call's answer is recorded.
    ToolOutputDelta {
        tool_use_id: String,
        delta: ToolOutputDelta,
    },
    /// The answer `id` is writing began thinking, or gave way to what
    /// follows: the moments as the agent timed them.
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    /// A tool call began running, at `at`.
    ToolStarted {
        tool_use_id: String,
        at: DateTime<Utc>,
    },
    /// The agent handed work to something that runs on its own: a command or
    /// a sub-agent.
    TaskStarted(DelegateTask),
    /// That work ended.
    TaskEnded { id: String },
    /// A record joined the agent's history and became its end.
    Recorded(model::prompts::Model),
    /// A tool call returned, before the results of its batch are recorded:
    /// the call is done even while the batch still waits on another.
    ToolDone(ToolResult),
    /// What the agent does now. A run that stopped early has recorded how
    /// first.
    Status(Status),
    /// A question the run waits on. The user's answer is reported as
    /// [`Self::QuestionDone`].
    Question(UserQuestion),
    /// The question `id` is no longer waiting: it was answered, skipped, or
    /// its run stopped.
    QuestionDone { id: String },
    /// The conversation now ends at `head`, or at nothing, without a record
    /// joining: what came after it is no longer the agent's history.
    HeadMoved { head: Option<Uuid> },
}

/// A question waiting for the user, and the way its answer reaches the run.
struct PendingQuestion {
    question: UserQuestion,
    waiting: Waiting,
}

/// What an answer to a waiting question does.
enum Waiting {
    /// Reaches the tool call the live run waits in.
    Live(oneshot::Sender<Vec<AskAnswer>>),
    /// Goes on from an `ask_user` call a restart or a rollback left
    /// unanswered, with the results of the turn's other calls kept.
    Recovered {
        tool_use_id: String,
        retained: Vec<ToolResult>,
    },
}

/// What waits in an agent's inbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InboxItem {
    /// A prompt, without its sender's line.
    Prompt(Vec<ContentBlock>),
    /// A control the host sends, apart from any user's words.
    Control(ControlAction),
    Compaction,
    /// The answer to a question the run waits on: the tool result its call
    /// names, handed to the run rather than recorded as something said.
    Answered(ToolResult),
}

impl From<Ask<SenderInfo>> for InboxItem {
    fn from(ask: Ask<SenderInfo>) -> Self {
        match ask {
            Ask::Prompt(content, _) => InboxItem::Prompt(content),
            Ask::Control(control) => InboxItem::Control(control.action),
            Ask::Compaction => InboxItem::Compaction,
        }
    }
}
pub struct AgentRuntime {
    id: String,
    narrator: bool,
    store: Store,
    /// What the agent is doing right now, as clients read it: kept beside the
    /// conversation, never persisted.
    ephemeral: loro::awareness::EphemeralStore,
    /// Where the agent keeps its row and its conversation: its own directory
    /// for an ordinary agent, or its save's directory in the Story it plays.
    home: std::path::PathBuf,
    history: History,
    configure: Configure,
    changes: broadcast::Sender<String>,
    agent: Agent<SenderInfo>,
    /// What the agent does, for its watchers.
    events: broadcast::Sender<AgentRuntimeEvent>,
    /// Questions the run waits on, oldest first. Shared with the projector,
    /// which reads them again when it falls behind, for they are where the
    /// waiting question stands — the authority the events only tell of.
    pending: Arc<StdMutex<Vec<PendingQuestion>>>,
}

impl AgentRuntime {
    /// Runs agent `id`, whose row and conversation `store` holds, going on
    /// from that conversation, on `settings` and with the `tools` it is
    /// offered. What it does is written to its history in the order it does
    /// it, and told to its watchers and on `changes`, until it is dropped.
    pub(crate) async fn open(
        id: &str,
        store: Store,
        settings: Arc<Settings>,
        tools: Offered,
        changes: broadcast::Sender<String>,
        ride: Weak<Ride>,
    ) -> Result<Self, RideError> {
        let home = store
            .agent_home(id)
            .await?
            .ok_or_else(|| RideError::UnknownAgent { id: id.to_string() })?;
        let row = record_at(&store, &home).await?;
        let narrator = row.is_narrator();
        let history = History::open(&home, id).await?;
        let context = history.context().await?;
        let events = broadcast::channel(UPDATES).0;
        let ephemeral = loro::awareness::EphemeralStore::new(i64::MAX / 2);
        let configure = Configure {
            id: id.to_string(),
            store: store.clone(),
            home: home.clone(),
            settings,
            tools,
            events: events.clone(),
            ride,
        };
        let journal = Journal {
            agent_id: id.to_string(),
            history: history.clone(),
        };
        let watchers = Watchers {
            agent_id: id.to_string(),
            history: history.clone(),
            events: events.clone(),
            changes: changes.clone(),
        };
        let run_config = {
            let configure = configure.clone();
            move || {
                let configure = configure.clone();
                async move { configure.config().await.map_err(|err| err.to_string()) }
            }
        };
        let seed = prompt::entries(&context);
        let waiting = prompt::waiting(&seed);
        let agent = Agent::spawn_waiting(
            seed,
            run_config,
            journal,
            watchers,
            waiting.as_ref().map(|waiting| waiting.tool_use_id.as_str()),
        )
        .await?;
        let pending: Vec<PendingQuestion> = waiting
            .map(|waiting| PendingQuestion {
                question: UserQuestion {
                    // The call's own id: what the question was asked under
                    // while it waited, so the card a client still holds
                    // names the question this process rebuilds.
                    id: waiting.tool_use_id.clone(),
                    agent_id: id.to_string(),
                    questions: waiting.questions,
                },
                waiting: Waiting::Recovered {
                    tool_use_id: waiting.tool_use_id,
                    retained: Vec::new(),
                },
            })
            .into_iter()
            .collect();
        let runtime = Self {
            id: id.to_string(),
            narrator,
            store,
            ephemeral: ephemeral.clone(),
            home,
            history,
            configure,
            changes,
            agent,
            events: events.clone(),
            pending: Arc::new(StdMutex::new(pending)),
        };
        // What reads a client's wish is held by the projector, which lives as
        // long as the runtime's events do: the store writes wishes to nobody
        // once it is dropped.
        runtime.project(ephemeral, row);
        Ok(runtime)
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// The id the workspace knows this agent by.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// What the agent is doing right now, for a client that keeps a copy:
    /// the status, the question waiting and what its tools did. The answer
    /// being written and the inbox that holds what waits to be taken in are
    /// the document's, not this store's.
    pub fn live(&self) -> loro::awareness::EphemeralStore {
        self.ephemeral.clone()
    }

    /// Keeps the ephemeral store ahead of what the agent does, until it is
    /// dropped.
    fn project(&self, store: loro::awareness::EphemeralStore, row: agents::Model) {
        let mut live = live::Live::new(LiveState {
            status: self.agent.status(),
            waiting: self.questions().first().map(|question| question.id.clone()),
            // What the agent runs on is the row's, and the store says it so a
            // client connecting now reads it beside everything else without
            // asking the row.
            model: row.model.clone(),
            effort: row.effort.clone(),
            ..Default::default()
        });
        live.publish(&store);
        let mut updates = self.events.subscribe();
        // The agent's watch is written before the status event goes out, and
        // the pending questions before a question event does; held here, a
        // projector that fell behind rewrites the status and the waiting
        // question from where they stand rather than from what it last
        // heard, which is what the lag took.
        let agent = self.agent.clone();
        let pending = self.pending.clone();
        // What reads a client's wish lives as long as the projector does, so
        // it is taken here and let go with the task below.
        let wanted = self.want(&store);
        tokio::spawn(async move {
            let _wanted = wanted;
            loop {
                match updates.recv().await {
                    Ok(event) => live.apply(&event, &store),
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let status = agent.status();
                        let waiting = pending
                            .lock()
                            .expect("questions lock poisoned")
                            .first()
                            .map(|pending| pending.question.id.clone());
                        live.lost(&store, status, waiting);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    /// What a client asked of the agent arrives on the store too, and the
    /// store is where it says so: a client that writes `interrupted` wants
    /// the run stopped, one that writes `compacting` wants the context
    /// summarised, and one that writes a model or an effort wants the agent's
    /// row to say so. Local writes are the projector's own and are left
    /// alone; an import is somebody else's word, and this is where it is read.
    ///
    /// No timestamp and no second field: what a client writes is what it
    /// wants, what the agent reaches is what it is, and the two are one value
    /// because the agent settles the wish it was given.
    fn want(&self, store: &loro::awareness::EphemeralStore) -> loro::Subscription {
        let agent = self.agent.clone();
        let live = store.clone();
        let row = Row {
            id: self.id.clone(),
            store: self.store.clone(),
            home: self.home.clone(),
            settings: self.configure.settings.clone(),
            changes: self.changes.clone(),
            ephemeral: self.ephemeral.clone(),
        };
        store.subscribe(Box::new(move |event| {
            if event.by != loro::awareness::EphemeralEventTrigger::Import {
                return true;
            }
            let agent = agent.clone();
            let row = row.clone();
            let asked = live::Asked::read(&live);
            tokio::spawn(async move {
                if let Some(status) = asked.status.clone() {
                    match status {
                        Status::Interrupted => {
                            agent.interrupt().await;
                        }
                        // A summary is a turn like any other: it waits its turn
                        // in the inbox, and the run that writes it says so.
                        Status::Compacting => {
                            let _ = agent.send(ride_agent::Ask::Compaction).await;
                        }
                        _ => {}
                    }
                }
                // The row, from the same store: a model or an effort a client
                // picked is what the agent's `agent.json` says from now on.
                if let Err(err) = row.settle(&asked).await {
                    eprintln!("warning: agent row of {} did not settle: {err}", row.id);
                }
            });
            true
        }))
    }

    /// Starts a delegate task in what the agent is doing now.
    pub fn start_task(&self, task: DelegateTask) {
        let _ = self.events.send(AgentRuntimeEvent::TaskStarted(task));
    }

    /// Ends the delegate task `id`, when there is one.
    pub fn end_task(&self, id: &str) {
        let _ = self
            .events
            .send(AgentRuntimeEvent::TaskEnded { id: id.to_string() });
    }

    /// What is written about the agent now.
    pub async fn record(&self) -> Result<agents::Model, RideError> {
        record_at(&self.store, &self.home).await
    }

    pub async fn rename(&self, name: &str) -> Result<(), RideError> {
        let _naming = self.store.naming().await;
        if self.record().await?.name != name {
            for other in self.store.agent_rows().await? {
                if other.id != self.id && other.name == name {
                    return Err(RideError::AgentNameTaken {
                        name: name.to_string(),
                    });
                }
            }
        }
        self.update(|agent| agent.name = name.to_string()).await
    }

    pub async fn set_description(&self, description: &str) -> Result<(), RideError> {
        let value = Some(description.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.update(|agent| agent.description = value).await
    }

    /// Moves the agent or Narrator onto `model`, from its next run on. An
    /// effort the new model does not declare falls back to its default.
    pub async fn set_model(&self, model: &str) -> Result<(), RideError> {
        self.configure.settings.check_model(Some(model))?;
        let config = self.configure.settings.config();
        let kept = record_at(&self.store, &self.home)
            .await?
            .effort
            .filter(|effort| {
                Effort::from_name(effort).is_some_and(|effort| {
                    config
                        .model(model)
                        .is_some_and(|(_, declared)| declared.effort.contains(&effort))
                })
            });
        self.update(|agent| {
            agent.model = Some(model.to_string());
            agent.effort = kept;
        })
        .await
    }

    /// Asks the agent's model for `effort` from its next run on; none follows
    /// the model's own default.
    pub async fn set_effort(&self, effort: Option<&str>) -> Result<(), RideError> {
        let model = record_at(&self.store, &self.home).await?.model;
        let effort = self
            .configure
            .settings
            .check_effort(model.as_deref(), effort)?;
        let effort = effort.map(|effort| effort.name().to_string());
        self.update(|agent| agent.effort = effort).await
    }

    /// Marks a Narrator finished, or resumes it. Only Narrators archive.
    pub async fn set_archived(&self, archived: bool) -> Result<(), RideError> {
        if !self.narrator {
            return Err(RideError::Usage {
                usage: "only a Narrator save can be archived".into(),
            });
        }
        self.update(|agent| agent.archived = archived).await
    }

    /// Puts `item` in the agent's inbox, from `sender`: it is taken in after
    /// whatever came before it, under the id this returns, which the
    /// agent's [`AgentRuntimeEvent::TookIn`] names when the take-in comes.
    /// Refused, before it is queued, while no run could start.
    pub async fn send(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
    ) -> Result<String, RideError> {
        self.send_as(item, sender, Uuid::now_v7()).await
    }

    /// Puts `item` in the agent's inbox under the id `as_id` names: what a
    /// sender that keeps the message in a document of its own uses, so the
    /// take-in [`AgentRuntimeEvent::TookIn`] names the entry the document
    /// holds and the two tell of one message.
    pub async fn send_as(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
        as_id: Uuid,
    ) -> Result<String, RideError> {
        let narrator =
            if self.narrator && matches!(item, InboxItem::Prompt(_) | InboxItem::Control(_)) {
                Some(self.record().await?)
            } else {
                None
            };
        self.configure.config().await?;
        self.skip_recovered().await?;
        if let Some(narrator) = narrator
            && narrator.archived
        {
            self.set_archived(false).await?;
        }
        let ask = match item {
            InboxItem::Prompt(content) => Ask::Prompt(content, sender),
            InboxItem::Control(action) => {
                // Whether a Story starts or continues is the story's own
                // fact, read here; a client names the move, not its stage.
                let action = if action == ControlAction::StoryAdvance {
                    if self.history.entries().await.is_empty() {
                        ControlAction::StoryStart
                    } else {
                        ControlAction::StoryContinue
                    }
                } else {
                    action
                };
                Ask::Control(narrator_control(action))
            }
            // An answer is the run's, not the queue's: it settles the question
            // the run waits on and goes, where a prompt would wait its turn.
            InboxItem::Answered(result) => {
                let call = result.tool_use_id.clone();
                // What the client chose, read here: the questions are the
                // record's, and `answer_question` renders them.
                let answers = crate::ask::answers_of(&result);
                return self
                    .answer_question(&call, answers)
                    .await
                    .map(|()| as_id.to_string());
            }
            InboxItem::Compaction => Ask::Compaction,
        };
        self.agent
            .send_as(ask, as_id)
            .await
            .map_err(|err| self.refused(err))
            .map(|id| id.to_string())
    }

    /// Takes back the newest of the agent's inbox, which is then never taken
    /// in: none once the inbox is empty.
    pub async fn withdraw(&self) -> Result<Option<InboxItem>, RideError> {
        let withdrawn = self.agent.withdraw().await;
        Ok(withdrawn.map_err(|err| self.refused(err))?.map(Into::into))
    }

    /// Stops the agent's run, and waits until it has settled: what it did is
    /// written down by then. Returns whether a run was in flight.
    pub async fn interrupt(&self) -> bool {
        let interrupted = self.agent.interrupt().await;
        // A question a restart left waiting has no run whose end would drop
        // it; the agent settled its tool call, so drop what watches it.
        self.drop_recovered();
        interrupted
    }

    pub fn status(&self) -> Status {
        self.agent.status()
    }

    /// The questions the run waits on, oldest first: what the ephemeral
    /// store seeded at open carries.
    pub(crate) fn questions(&self) -> Vec<UserQuestion> {
        self.pending
            .lock()
            .expect("questions lock poisoned")
            .iter()
            .map(|pending| pending.question.clone())
            .collect()
    }

    /// Whether a question waits for the user.
    pub fn has_questions(&self) -> bool {
        !self
            .pending
            .lock()
            .expect("questions lock poisoned")
            .is_empty()
    }

    /// Asks the user `questions` and waits for one answer to all of them. The
    /// wait ends only when a client answers or skips them, or the run stops;
    /// a stopped run drops the question and tells its watchers it is done.
    pub async fn ask_user(&self, questions: Vec<AskQuestion>) -> Result<Vec<AskAnswer>, RideError> {
        // The call the model made names the question: the same id the
        // document keeps for it, so a restart that reads the call back
        // rebuilds the wait under the name a client's card already holds,
        // and the answer that card sends finds it. Without a call id — an
        // ask made outside a tool run — a fresh one stands.
        let id = crate::tools::call_id().unwrap_or_else(|| {
            eprintln!("diag: ask_user had no call id in scope; naming a question afresh");
            Uuid::new_v4().to_string()
        });
        eprintln!("diag: ask_user names question {id}");
        let question = UserQuestion {
            id: id.clone(),
            agent_id: self.id.clone(),
            questions,
        };
        let (answer, answers) = oneshot::channel();
        self.pending
            .lock()
            .expect("questions lock poisoned")
            .push(PendingQuestion {
                question: question.clone(),
                waiting: Waiting::Live(answer),
            });
        let _ = self.events.send(AgentRuntimeEvent::Question(question));
        let _ = self.changes.send(self.id.clone());

        let guard = QuestionGuard { runtime: self, id };
        let answers = answers.await.unwrap_or_default();
        drop(guard);
        Ok(answers)
    }

    /// Answers the waiting question `id` with what the user chose for each
    /// question. An empty answer is a skip. A question a restart left waiting
    /// answers its tool call and goes on running.
    pub async fn answer_question(
        &self,
        id: &str,
        answers: Vec<AskAnswer>,
    ) -> Result<(), RideError> {
        let pending = {
            let mut pending = self.pending.lock().expect("questions lock poisoned");
            let at = pending
                .iter()
                .position(|pending| pending.question.id == id)
                .ok_or_else(|| RideError::UnknownQuestion { id: id.to_string() })?;
            pending.remove(at)
        };
        let _ = self
            .events
            .send(AgentRuntimeEvent::QuestionDone { id: id.to_string() });
        let PendingQuestion { question, waiting } = pending;
        if self.narrator {
            for choice in choice_logs(&question.questions, &answers) {
                if let Err(err) =
                    crate::ride::logs::append_choice(self.history(), &choice.title, &choice.body)
                        .await
                {
                    let id = &self.id;
                    eprintln!("warning: narrator {id} could not log a choice: {err}");
                }
            }
        }
        let _ = self.changes.send(self.id.clone());
        match waiting {
            Waiting::Live(answer) => {
                let _ = answer.send(answers);
                Ok(())
            }
            Waiting::Recovered {
                tool_use_id,
                mut retained,
            } => {
                retained.push(ToolResult {
                    tool_use_id,
                    name: "ask_user".into(),
                    content: crate::ask::answer_content(&question.questions, answers),
                    is_error: false,
                    ..Default::default()
                });
                self.agent
                    .resume_all(retained)
                    .await
                    .map_err(|err| self.refused(err))
            }
        }
    }

    /// Skips a question a restart left waiting, and goes on: what a new
    /// prompt asks for means the user moved on.
    async fn skip_recovered(&self) -> Result<(), RideError> {
        let pending = {
            let mut pending = self.pending.lock().expect("questions lock poisoned");
            pending
                .iter()
                .position(|pending| matches!(pending.waiting, Waiting::Recovered { .. }))
                .map(|at| pending.remove(at))
        };
        let Some(PendingQuestion {
            question,
            waiting:
                Waiting::Recovered {
                    tool_use_id,
                    mut retained,
                },
        }) = pending
        else {
            return Ok(());
        };
        let _ = self.events.send(AgentRuntimeEvent::QuestionDone {
            id: question.id.clone(),
        });
        let _ = self.changes.send(self.id.clone());
        retained.push(ToolResult {
            tool_use_id,
            name: "ask_user".into(),
            content: crate::ask::answer_content(&question.questions, Vec::new()),
            is_error: false,
            ..Default::default()
        });
        self.agent
            .resume_all(retained)
            .await
            .map_err(|err| self.refused(err))
    }

    /// How much of the context the agent's history takes, as its provider
    /// last counted it; never estimated.
    pub fn context(&self) -> Option<Usage> {
        self.agent.context()
    }

    /// What the agent's requests were counted, added up over its whole chain,
    /// a fork's shared start too, with the one in flight as far as it is
    /// reported.
    pub async fn spent(&self) -> Result<Spent, RideError> {
        let live = self
            .agent
            .inspect(|agent| agent.writing.and_then(|entry| entry.usage))
            .await
            .map_err(|err| self.refused(err))?;
        let mut spent = self.history.spent().await?;
        if let Some(live) = live {
            spent.add(live);
        }
        Ok(spent)
    }

    /// When the last of the agent's history was written.
    pub async fn last_active(&self) -> Result<Option<DateTime<Utc>>, RideError> {
        let at = self
            .agent
            .inspect(|agent| agent.history.last().map(|entry| entry.at))
            .await;
        at.map_err(|err| self.refused(err))
    }

    /// Subscribes to what the agent does from now on: the records joining its
    /// conversation, and a conversation that ends earlier.
    pub async fn watch(&self) -> Result<broadcast::Receiver<AgentRuntimeEvent>, RideError> {
        let events = self.events.clone();
        self.agent
            .inspect(move |_| events.subscribe())
            .await
            .map_err(|err| self.refused(err))
    }

    /// Drops a question a restart left waiting, with the history it waited on.
    fn drop_recovered(&self) {
        let removed: Vec<String> = {
            let mut pending = self.pending.lock().expect("questions lock poisoned");
            let mut removed = Vec::new();
            pending.retain(|pending| {
                let recovered = matches!(pending.waiting, Waiting::Recovered { .. });
                if recovered {
                    removed.push(pending.question.id.clone());
                }
                !recovered
            });
            removed
        };
        for id in &removed {
            let _ = self
                .events
                .send(AgentRuntimeEvent::QuestionDone { id: id.clone() });
        }
        if !removed.is_empty() {
            let _ = self.changes.send(self.id.clone());
        }
    }

    /// Stops the agent for good, and waits until its run has settled: what
    /// it did is written down by then, and nothing reaches it after.
    pub(super) async fn stop(&self) {
        self.agent.close().await;
    }

    /// Writes what a stop would otherwise leave in the conversation's line
    /// buffer: the increments a closed window held back join the log, so a
    /// restart reads what a client was already told.
    pub async fn flush_on_stop(&self) -> Result<(), RideError> {
        self.history.flush_on_stop().await
    }

    /// What the agent refusing with `err` is: a closed agent is gone.
    fn refused(&self, err: AgentError) -> RideError {
        match err {
            AgentError::Closed => RideError::UnknownAgent {
                id: self.id.clone(),
            },
            err => err.into(),
        }
    }

    /// Writes what `change` leaves of the agent's row.
    async fn update(&self, change: impl FnOnce(&mut agents::Model)) -> Result<(), RideError> {
        self.store
            .modify(&self.home.join(AGENT), |agent| {
                change(agent);
                Ok(())
            })
            .await?
            .ok_or_else(|| RideError::UnknownAgent {
                id: self.id.clone(),
            })?;
        // The store says what the row now says, so a client reading the live
        // state sees what the agent runs on without asking the row.
        self.publish_row().await;
        let _ = self.changes.send(self.id.clone());
        Ok(())
    }

    /// Writes the row's model and effort into the live store. The write is
    /// this side's own, so `want` reads it as a state and not as a wish: what
    /// a client asked for and what the row settled on are one value.
    async fn publish_row(&self) {
        if let Ok(held) = record_at(&self.store, &self.home).await {
            if let Ok(model) = serde_json::to_value(&held.model) {
                self.ephemeral.set(MODEL, loro::LoroValue::from(model));
            }
            if let Ok(effort) = serde_json::to_value(&held.effort) {
                self.ephemeral.set(EFFORT, loro::LoroValue::from(effort));
            }
        }
    }
}

/// The row of one agent, as the store a client writes can change it: what
/// settling a wish needs, held on its own because the projector that reads
/// the wish outlives the runtime's own borrow.
#[derive(Clone)]
struct Row {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    settings: Arc<Settings>,
    changes: broadcast::Sender<String>,
    /// The store the row's own facts are written into: what the agent runs
    /// on is read beside everything else.
    ephemeral: loro::awareness::EphemeralStore,
}

impl Row {
    /// Makes the row say what a client asked of it: the model and the effort,
    /// when the store carries them. A wish is written on the store and lands
    /// here, which is where every side reads the agent from — one direction,
    /// with the row the thing that is read.
    async fn settle(&self, asked: &live::Asked) -> Result<(), RideError> {
        let model = asked.model.clone();
        let effort = asked.effort.clone();
        if model.is_none() && effort.is_none() {
            return Ok(());
        }
        let held = record_at(&self.store, &self.home).await?;
        // What the row already says is nothing to write: the wish and the
        // fact are one value, so the two agreeing is the wish settled.
        if held.model == model && held.effort == effort {
            return Ok(());
        }
        let kept = match &model {
            Some(model) => {
                self.settings.check_model(Some(model))?;
                // An effort the new model does not declare falls back to the
                // model's own default, which is what a change of model does
                // anywhere else.
                let config = self.settings.config();
                effort.clone().filter(|effort| {
                    Effort::from_name(effort).is_some_and(|effort| {
                        config
                            .model(model)
                            .is_some_and(|(_, declared)| declared.effort.contains(&effort))
                    })
                })
            }
            None => {
                self.settings
                    .check_effort(held.model.as_deref(), effort.as_deref())?;
                effort
            }
        };
        self.store
            .modify(&self.home.join(AGENT), |agent: &mut agents::Model| {
                if model.is_some() {
                    agent.model = model.clone();
                }
                agent.effort = kept.clone();
                Ok(())
            })
            .await?
            .ok_or_else(|| RideError::UnknownAgent {
                id: self.id.clone(),
            })?;
        let _ = self.changes.send(self.id.clone());
        Ok(())
    }

    /// Writes the row's model and effort into the live store. The write is
    /// this side's own, so `want` reads it as a state and not as a wish: what
    /// a client asked for and what the row settled on are one value.
    async fn publish_row(&self) {
        if let Ok(held) = record_at(&self.store, &self.home).await {
            if let Ok(model) = serde_json::to_value(&held.model) {
                self.ephemeral.set(MODEL, loro::LoroValue::from(model));
            }
            if let Ok(effort) = serde_json::to_value(&held.effort) {
                self.ephemeral.set(EFFORT, loro::LoroValue::from(effort));
            }
        }
    }
}

/// What agent `id`'s runs are configured from.
#[derive(Clone)]
struct Configure {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    settings: Arc<Settings>,
    tools: Offered,
    events: broadcast::Sender<AgentRuntimeEvent>,
    ride: Weak<Ride>,
}

impl Configure {
    /// What a run runs with: the agent's model as the config has it now and
    /// its static role prompt. Refused on no model, or on one the config does
    /// not have.
    async fn config(&self) -> Result<Arc<AgentConfig<SenderInfo>>, RideError> {
        let row = record_at(&self.store, &self.home).await?;
        let subagent = row.parent_id.is_some();
        let system_prompt = if row.is_narrator() {
            self.settings.narrator_system_prompt()
        } else if subagent {
            self.settings.subagent_system_prompt()
        } else {
            self.settings.system_prompt()
        };
        let model_name = row.model.clone().ok_or_else(|| RideError::NoModel {
            id: self.id.clone(),
        })?;
        let config = self.settings.config();
        let (provider, model) =
            config
                .model(&model_name)
                .ok_or_else(|| RideError::UnknownModel {
                    model: model_name.clone(),
                })?;
        let caller = Caller {
            agent_id: self.id.clone(),
            vision: model.sees_images(),
            subagent,
            narrator: row.is_narrator(),
            cwd: None,
        };
        Ok(Arc::new(AgentConfig {
            protocol: ride_ai::Protocol::new(&provider.endpoint),
            session: caller.agent_id.clone(),
            model: ride_ai::ModelConfig {
                effort: row
                    .effort
                    .as_deref()
                    .and_then(Effort::from_name)
                    .filter(|effort| model.effort.contains(effort)),
                ..model.config(&model_name)
            },
            system_prompt: Some(system_prompt),
            tools: (self.tools)(caller, self.events.clone()),
            compaction: CompactionConfig {
                instructions: prompts::COMPACTION.to_string(),
                context_window: model.context_length,
            },
            render: prompt::render,
            resolve_image: Some(self.image_resolver()),
            place_image: (!model.sees_images()).then(|| self.image_placer()),
        }))
    }

    /// Names the file an outgoing request's image is kept in, for a model
    /// that cannot see images: the path on this machine, for it to point a
    /// tool that looks at images for it.
    fn image_placer(&self) -> PlaceImage {
        let ride = self.ride.clone();
        let agent_id = self.id.clone();
        Arc::new(move |url: String| {
            let ride = ride.clone();
            let agent_id = agent_id.clone();
            Box::pin(async move { ride.upgrade()?.place_image(&agent_id, &url).await })
        })
    }

    /// Reads what an outgoing request's images name: an `asset:` handle
    /// becomes the bytes it holds under this agent's owner, so the history
    /// keeps references and the model still sees the image.
    fn image_resolver(&self) -> ResolveImage {
        let ride = self.ride.clone();
        let agent_id = self.id.clone();
        Arc::new(move |url: String| {
            let ride = ride.clone();
            let agent_id = agent_id.clone();
            Box::pin(async move { ride.upgrade()?.resolve_image(&agent_id, &url).await })
        })
    }
}

/// The row kept in `home`.
async fn record_at(store: &Store, home: &std::path::Path) -> Result<agents::Model, RideError> {
    store
        .read(&home.join(AGENT))
        .await?
        .ok_or_else(|| RideError::UnknownAgent {
            id: home
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
}

/// Drops a waiting question however the wait ends: answered questions have
/// already been removed, and a stopped run leaves the question here to be
/// removed and its watchers told.
struct QuestionGuard<'a> {
    runtime: &'a AgentRuntime,
    id: String,
}

impl Drop for QuestionGuard<'_> {
    fn drop(&mut self) {
        let removed = {
            let mut pending = self
                .runtime
                .pending
                .lock()
                .expect("questions lock poisoned");
            match pending
                .iter()
                .position(|pending| pending.question.id == self.id)
            {
                Some(at) => {
                    pending.remove(at);
                    true
                }
                None => false,
            }
        };
        if removed {
            let _ = self.runtime.events.send(AgentRuntimeEvent::QuestionDone {
                id: self.id.clone(),
            });
            let _ = self.runtime.changes.send(self.runtime.id.clone());
        }
    }
}

/// The Story log entry one answered question produces, before it is written.
struct ChoiceLog {
    title: String,
    body: String,
}

/// The entries a run of answers produces: one per answered question, its
/// values trimmed and joined, and nothing for a skipped or unknown question.
fn choice_logs(questions: &[AskQuestion], answers: &[AskAnswer]) -> Vec<ChoiceLog> {
    answers
        .iter()
        .filter_map(|answer| {
            let question = questions.get(answer.question)?;
            let values = answer
                .values
                .iter()
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>();
            if values.is_empty() {
                return None;
            }
            Some(ChoiceLog {
                title: question.header.clone(),
                body: format!("{}\n→ {}", question.question.trim(), values.join(", ")),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_become_log_entries_but_skips_do_not() {
        use crate::ask::AskOption;
        let questions = vec![AskQuestion {
            question: "Where to?".into(),
            header: "Where".into(),
            options: vec![
                AskOption {
                    label: "North".into(),
                    description: String::new(),
                },
                AskOption {
                    label: "South".into(),
                    description: String::new(),
                },
            ],
            multi_select: false,
            disable_custom_input: false,
        }];
        let logs = choice_logs(
            &questions,
            &[AskAnswer {
                question: 0,
                values: vec!["North".into()],
            }],
        );
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].title, "Where");
        assert_eq!(logs[0].body, "Where to?\n→ North");
        assert!(choice_logs(&questions, &[]).is_empty());
        assert!(
            choice_logs(
                &questions,
                &[AskAnswer {
                    question: 0,
                    values: vec![]
                }]
            )
            .is_empty()
        );
    }
}
