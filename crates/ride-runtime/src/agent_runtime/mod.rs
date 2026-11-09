//! One agent, from its first use until it is deleted: what is written about
//! it, the [`ride_agent::Agent`] it runs as, how what it does is written down
//! in its [`History`], what it runs on, and who watches it.

mod conversation;
mod history;
mod journal;
mod memory;
mod prompt;
mod prompts;
mod settings;

pub(crate) use prompts::WORKER_MEDIA;

pub use conversation::{Conversation, InboxEntry};
pub use history::{History, Spent};
pub use memory::MemoryRead;
pub use prompt::prompt_blocks;
pub use prompt::{
    Compaction, Control, ControlAction, Notice, Prompt, Sender, SenderInfo, State, narrator_control,
};
pub use settings::Settings;

use crate::ask::{AskAnswer, AskQuestion, UserQuestion};
use crate::error::RideError;
use crate::ride::Ride;
use crate::store::model::agents;
use crate::store::{AGENT, Store};
use crate::tools::{Caller, Offered};
use chrono::{DateTime, Utc};
use journal::{Journal, Watchers};
use ride_agent::{
    Agent, AgentConfig, AgentError, Ask, CompactionConfig, PlaceImage, ResolveImage, Status,
};
use ride_ai::{ContentBlock, Effort, ToolResult, Usage};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

/// How many updates a watcher of one agent may fall behind before it misses
/// some.
const UPDATES: usize = 1024;

/// What happens to one agent, in the order it happens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentRuntimeEvent {
    /// The oldest of the agent's inbox, the one `id` names, was taken in.
    TookIn(String),
    /// What the agent does now.
    Status(Status),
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

pub struct AgentRuntime {
    id: String,
    narrator: bool,
    store: Store,
    /// Where the agent keeps its row and its conversation: its own directory
    /// for an ordinary agent, or its save's directory in the Story it plays.
    home: std::path::PathBuf,
    history: History,
    configure: Configure,
    changes: broadcast::Sender<String>,
    agent: Agent<SenderInfo>,
    /// What the agent does, for its watchers.
    events: broadcast::Sender<AgentRuntimeEvent>,
    /// Questions the run waits on, oldest first.
    pending: Arc<StdMutex<Vec<PendingQuestion>>>,
    /// Subscription that listens for client wishes (`Interrupted`, `Compacting`)
    /// written into the conversation document.
    _wanted: loro::Subscription,
}

impl AgentRuntime {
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
        let (model, effort) = history.config();
        let row = record_at(&store, &home).await?;
        if row.model != model || row.effort != effort {
            if model.is_some() || effort.is_some() {
                let mut wrote = row.clone();
                wrote.model = model;
                wrote.effort = effort;
                store
                    .modify(&home.join(AGENT), |agent: &mut agents::Model| {
                        *agent = wrote.clone();
                        Ok(())
                    })
                    .await?;
            } else if let Err(err) = history
                .set_config(row.model.as_deref(), row.effort.as_deref())
                .await
            {
                eprintln!("warning: agent {id} config was not kept: {err}");
            }
        }
        if history.state().is_some_and(|state| state.is_busy())
            && let Err(err) = history.set_state(&Status::Interrupted).await
        {
            eprintln!("warning: agent {id} was cut off and its state was not kept: {err}");
        }
        if let Err(err) = history.inbox_release_taken().await {
            eprintln!("warning: agent {id} could not release its taken turns: {err}");
        }
        let context = history.context().await?;
        let events = broadcast::channel(UPDATES).0;
        let configure = Configure {
            id: id.to_string(),
            store: store.clone(),
            home: home.clone(),
            settings,
            tools,
            history: history.clone(),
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
        history.set_waiting(pending.first().map(|p| p.question.id.as_str()));
        let wanted = wanted(&agent, &history);
        Ok(Self {
            id: id.to_string(),
            narrator,
            store,
            home,
            history,
            configure,
            changes,
            agent,
            events,
            pending: Arc::new(StdMutex::new(pending)),
            _wanted: wanted,
        })
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// The id the workspace knows this agent by.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Syncs the waiting question id in the conversation document with `pending`.
    fn sync_waiting(&self) {
        let waiting = self
            .pending
            .lock()
            .expect("questions lock poisoned")
            .first()
            .map(|p| p.question.id.clone());
        self.history.set_waiting(waiting.as_deref());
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

    /// Marks a Narrator finished, or resumes it. Only Narrators archive.
    pub async fn set_archived(&self, archived: bool) -> Result<(), RideError> {
        if !self.narrator {
            return Err(RideError::Usage {
                usage: "only a Narrator save can be archived".into(),
            });
        }
        self.update(|agent| agent.archived = archived).await
    }

    /// Puts `item` in the agent's inbox, from `sender`.
    pub async fn send(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
    ) -> Result<String, RideError> {
        self.send_as(item, sender, Uuid::now_v7()).await
    }

    /// Puts `item` in the agent's inbox under the id `as_id` names.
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
                let action = if action == ControlAction::StoryAdvance {
                    if self.history.entries().is_empty() {
                        ControlAction::StoryStart
                    } else {
                        ControlAction::StoryContinue
                    }
                } else {
                    action
                };
                Ask::Control(narrator_control(action))
            }
            InboxItem::Answered(result) => {
                let call = result.tool_use_id.clone();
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

    /// Stops the agent's run, and waits until it has settled.
    pub async fn interrupt(&self) -> bool {
        let interrupted = self.agent.interrupt().await;
        self.drop_recovered();
        interrupted
    }

    /// Drops queued inbox items the document no longer holds: what a
    /// take-back removed from the conversation must not reach the agent.
    pub fn retain_inbox(&self, keep: std::collections::HashSet<uuid::Uuid>) {
        self.agent.retain_inbox(keep);
    }

    /// What the agent is doing.
    pub fn status(&self) -> Status {
        self.history.state().unwrap_or_else(|| self.agent.status())
    }

    /// Whether a question waits for the user.
    pub fn has_questions(&self) -> bool {
        !self
            .pending
            .lock()
            .expect("questions lock poisoned")
            .is_empty()
    }

    /// Asks the user `questions` and waits for one answer to all of them.
    pub async fn ask_user(&self, questions: Vec<AskQuestion>) -> Result<Vec<AskAnswer>, RideError> {
        let id = crate::tools::call_id().unwrap_or_else(|| Uuid::new_v4().to_string());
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
                question,
                waiting: Waiting::Live(answer),
            });
        self.sync_waiting();
        let _ = self.changes.send(self.id.clone());

        let guard = QuestionGuard { runtime: self, id };
        let answers = answers.await.unwrap_or_default();
        drop(guard);
        Ok(answers)
    }

    /// Answers the waiting question `id` with what the user chose.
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
        self.sync_waiting();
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

    /// Skips a question a restart left waiting, and goes on.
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
        self.sync_waiting();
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

    /// What the agent's requests were counted, added up over its whole chain.
    pub async fn spent(&self) -> Result<Spent, RideError> {
        let live = self
            .agent
            .inspect(|agent| agent.writing.and_then(|entry| entry.usage))
            .await
            .map_err(|err| self.refused(err))?;
        let mut spent = self.history.spent();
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

    /// Subscribes to what the agent does from now on.
    pub async fn watch(&self) -> Result<broadcast::Receiver<AgentRuntimeEvent>, RideError> {
        let events = self.events.clone();
        self.agent
            .inspect(move |_| events.subscribe())
            .await
            .map_err(|err| self.refused(err))
    }

    /// Drops a question a restart left waiting, with the history it waited on.
    fn drop_recovered(&self) {
        let removed = {
            let mut pending = self.pending.lock().expect("questions lock poisoned");
            let before = pending.len();
            pending.retain(|pending| !matches!(pending.waiting, Waiting::Recovered { .. }));
            pending.len() != before
        };
        if removed {
            self.sync_waiting();
            let _ = self.changes.send(self.id.clone());
        }
    }

    /// Stops the agent for good, and waits until its run has settled.
    pub(super) async fn stop(&self) {
        self.agent.close().await;
        self.history.persisted().await;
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
        self.publish_config().await;
        let _ = self.changes.send(self.id.clone());
        Ok(())
    }

    /// Makes the row say what the document says the agent runs on.
    pub async fn settle_config(&self) -> Result<(), RideError> {
        if self.history.document().get_map("config").is_empty() {
            return Ok(());
        }
        let (model, effort) = self.history.config();
        let held = self.record().await?;
        if held.model == model && held.effort == effort {
            return Ok(());
        }
        if let Some(model) = model.as_deref() {
            self.configure.settings.check_model(Some(model))?;
        }
        let effort = match self
            .configure
            .settings
            .check_effort(model.as_deref(), effort.as_deref())
        {
            Ok(valid) => valid.map(|e| e.name().to_string()),
            Err(_) if held.model != model => None,
            Err(err) => return Err(err),
        };
        let mut wrote = held;
        wrote.model = model;
        wrote.effort = effort;
        self.store
            .modify(&self.home.join(AGENT), |agent: &mut agents::Model| {
                *agent = wrote.clone();
                Ok(())
            })
            .await?
            .ok_or_else(|| RideError::UnknownAgent {
                id: self.id.clone(),
            })?;
        self.publish_config().await;
        let _ = self.changes.send(self.id.clone());
        Ok(())
    }

    /// Writes the row's model and effort into the document.
    async fn publish_config(&self) {
        let Ok(held) = self.record().await else {
            return;
        };
        if let Err(err) = self
            .history
            .set_config(held.model.as_deref(), held.effort.as_deref())
            .await
        {
            eprintln!("warning: agent {} config was not kept: {err}", self.id);
        }
    }
}

fn wanted(agent: &Agent<SenderInfo>, history: &History) -> loro::Subscription {
    let agent = agent.clone();
    let history = history.clone();
    let watching = history.clone();
    watching.subscribe(move || {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let agent = agent.clone();
        let history = history.clone();
        runtime.spawn(async move {
            let Some(state) = history.state() else {
                return;
            };
            match state {
                Status::Interrupted => {
                    agent.interrupt().await;
                }
                Status::Compacting => {
                    // 为什么：先清掉文档里的 "compacting" 愿望再发送——
                    // 若留着，这次 set_state 写入又会唤醒这个订阅，同一
                    // 愿望被反复消费，agent 被无限次塞进 Compaction。
                    // 改回 Answering 表示「循环来接手」，一次性消费。
                    let _ = history.set_state(&Status::Answering).await;
                    let _ = agent.send(ride_agent::Ask::Compaction).await;
                }
                _ => {}
            }
        });
    })
}

/// What agent `id`'s runs are configured from.
#[derive(Clone)]
struct Configure {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    settings: Arc<Settings>,
    tools: Offered,
    history: History,
    ride: Weak<Ride>,
}

impl Configure {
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
            tools: (self.tools)(caller, self.history.clone()),
            compaction: CompactionConfig {
                instructions: prompts::COMPACTION.to_string(),
                context_window: model.context_length,
            },
            render: prompt::render,
            resolve_image: Some(self.image_resolver()),
            place_image: (!model.sees_images()).then(|| self.image_placer()),
        }))
    }

    fn image_placer(&self) -> PlaceImage {
        let ride = self.ride.clone();
        let agent_id = self.id.clone();
        Arc::new(move |url: String| {
            let ride = ride.clone();
            let agent_id = agent_id.clone();
            Box::pin(async move { ride.upgrade()?.place_image(&agent_id, &url).await })
        })
    }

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

/// Drops a waiting question however the wait ends.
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
            self.runtime.sync_waiting();
            let _ = self.runtime.changes.send(self.runtime.id.clone());
        }
    }
}

struct ChoiceLog {
    title: String,
    body: String,
}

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
