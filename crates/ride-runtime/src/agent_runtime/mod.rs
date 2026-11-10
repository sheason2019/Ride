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

use crate::error::RideError;
use crate::ride::Ride;
use crate::store::model::agents;
use crate::store::{AGENT, Store};
use crate::tools::{Caller, Offered};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
pub(crate) use journal::HttpSseModule;
#[cfg(test)]
pub(crate) use journal::HttpSseRequest;
use journal::RuntimeHost;
use ride_agent::{Agent, AgentLoopModule};
use ride_kernel::{
    AgentConfig, AgentError, Ask, Bundle, CompactionConfig, ConfigModule, Orchestrator, PlaceImage,
    ProviderModule, ResolveImage, Status, ToolBusModule, WasmRuntime,
};
use ride_kernel::{ContentBlock, Effort, Usage};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};
use tokio::sync::broadcast;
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

/// What waits in an agent's inbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InboxItem {
    /// A prompt, without its sender's line.
    Prompt(Vec<ContentBlock>),
    /// A control the host sends, apart from any user's words.
    Control(ControlAction),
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
    orchestrator: Orchestrator,
    /// What the agent does, for its watchers.
    events: broadcast::Sender<AgentRuntimeEvent>,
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
            && let Err(err) = history.set_state(&Status::Interrupted)
        {
            eprintln!("warning: agent {id} was cut off and its state was not kept: {err}");
        }
        if let Err(err) = history.inbox_release_taken().await {
            eprintln!("warning: agent {id} could not release its taken turns: {err}");
        }
        let events = broadcast::channel(UPDATES).0;
        let host = RuntimeHost {
            agent_id: id.to_string(),
            history: history.clone(),
            events: events.clone(),
            changes: changes.clone(),
            ride: ride.clone(),
        };
        let wasm = WasmRuntime::new().map_err(RideError::Corrupt)?;
        let orchestrator = Orchestrator::new();
        if let Some(ride_arc) = ride.upgrade() {
            ride_arc.orchestrator().share_link(&orchestrator);
        }
        let configure = Configure {
            id: id.to_string(),
            store: store.clone(),
            home: home.clone(),
            settings,
            tools,
            history: history.clone(),
            ride,
            wasm: wasm.clone(),
            bus: orchestrator.bus(),
        };
        let loop_module = Arc::new(AgentLoopModule::new(configure.clone()));
        let mut bundle = Bundle::new(id, ride_kernel::PROTOCOL_VERSION).with_module(host);
        bundle.add_shared(loop_module.clone());
        let user_bundle = wasm
            .load_bundle_dir(&home.join("bundle"))
            .await
            .map_err(RideError::Corrupt)?;
        for module in user_bundle.modules() {
            bundle.add_shared(module.clone());
        }
        orchestrator.mount_bundle(bundle);
        let agent = loop_module.boot(&orchestrator.bus()).await?;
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
            orchestrator,
            events,
            _wanted: wanted,
        })
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// The Wasmtime runtime for this agent.
    pub fn wasm(&self) -> &WasmRuntime {
        &self.configure.wasm
    }

    /// The kernel orchestrator routing all modules in this agent's bundle.
    pub fn orchestrator(&self) -> &Orchestrator {
        &self.orchestrator
    }

    /// The id the workspace knows this agent by.
    pub fn id(&self) -> &str {
        &self.id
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
        };
        // A wish to stop, honoured already, must not outlive the message
        // that starts the next run: the document says Answering before the
        // queue does, so no late reader of the state stops the run it
        // names.
        if matches!(self.history.state(), Some(Status::Interrupted)) {
            let _ = self.history.set_state(&Status::Answering);
        }
        self.agent
            .send_as(ask, as_id)
            .await
            .map_err(|err| self.refused(err))
            .map(|id| id.to_string())
    }

    /// Stops the agent's run, and waits until it has settled.
    pub async fn interrupt(&self) -> bool {
        self.agent.interrupt().await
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
    watching.subscribe_state(move || {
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
                    // A stop's own write-back reaches the document as
                    // Interrupted too; an agent already standing there
                    // heard the wish, and this is only its echo.
                    if !matches!(agent.status(), Status::Interrupted) {
                        agent.interrupt().await;
                    }
                }
                Status::Compacting => {
                    // 为什么：先清掉文档里的 "compacting" 愿望再发送——
                    // 若留着，这次 set_state 写入又会唤醒这个订阅，同一
                    // 愿望被反复消费，agent 被无限次塞进 Compaction。
                    // 改回 Answering 表示「循环来接手」，一次性消费。
                    let _ = history.set_state(&Status::Answering);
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
    wasm: WasmRuntime,
    bus: ride_kernel::Bus,
}

impl ConfigModule<SenderInfo> for Configure {
    fn configure(&self) -> BoxFuture<'static, Result<Arc<AgentConfig<SenderInfo>>, String>> {
        let configure = self.clone();
        Box::pin(async move { configure.config().await.map_err(|err| err.to_string()) })
    }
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
        let (provider_name, _provider, model) = config
            .model_with_provider_name(&model_name)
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
        let run_orch = Orchestrator::new();
        for tool in (self.tools)(caller, self.history.clone()) {
            run_orch.mount_module(Arc::new(ToolBusModule::new(tool)));
        }
        let run_bus = run_orch.bus();
        let provider: Arc<dyn ProviderModule> = self.bus.provider_named("ai.stream", provider_name);
        let mut tools = run_bus.tools();
        tools.extend(self.bus.tools());
        Ok(Arc::new(AgentConfig {
            provider,
            session: self.id.clone(),
            model: ride_kernel::ModelConfig {
                effort: row
                    .effort
                    .as_deref()
                    .and_then(Effort::from_name)
                    .filter(|effort| model.effort.contains(effort)),
                ..model.config(&model_name)
            },
            system_prompt: Some(system_prompt),
            tools,
            compaction: CompactionConfig {
                instructions: prompts::COMPACTION.to_string(),
                context_window: model.context_length,
            },
            render: prompt::render,
            resolve_image: Some(self.image_resolver()),
            place_image: (!model.sees_images()).then(|| self.image_placer()),
            runtime_guard: Some(Arc::new(run_orch)),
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
