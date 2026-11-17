//! One agent, from its first use until it is deleted: what is written about
//! it, the [`crate::workspace::engine::Agent`] it runs as, how what it does is written down
//! in its [`History`], what it runs on, and who watches it.

// The file is named for what it holds — the conversation — and so is this
// module; `conversation::Conversation` is the path every other module uses.
#[allow(
    clippy::module_inception,
    reason = "the module and its parent are both named for the conversation"
)]
mod conversation;
mod history;
mod journal;
mod prompt;
mod prompts;
mod settings;

pub use conversation::{Conversation, InboxEntry};
pub use history::{History, RecordRead, Spent};
pub use prompt::{Compaction, Notice, Prompt, Sender, SenderInfo, State};
pub use settings::Settings;

use crate::ai::AiProvider;
use crate::ai::{ContentBlock, Effort, ModelConfig, Usage};
use crate::workspace::engine::{
    Agent, AgentConfig, AgentError, Ask, CompactionConfig, ConfigModule, Engine, Kernel,
    PlaceImage, ProviderModule, ResolveImage, Status,
};
use crate::workspace::error::RideError;
use crate::workspace::ride::Ride;
use crate::workspace::store::model::agents;
use crate::workspace::store::{AGENT, Store};
use crate::workspace::tools::{Caller, Offered};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use journal::RuntimeHost;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

const UPDATES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentRuntimeEvent {
    TookIn(String),
    Status(Status),
}

/// What a task's run came to, as the watch over it saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// The agent came back to rest: the task is done.
    Idle,
    /// The run was stopped before it finished.
    Interrupted,
    /// The run broke, and what broke it.
    Failed(String),
}

/// Waits until the turn `item` names is over, and answers how it ended. The
/// error is the watch itself failing — events missed, or the agent gone —
/// which is not an ending the run chose.
pub(crate) async fn wait_for_item(
    mut updates: broadcast::Receiver<AgentRuntimeEvent>,
    item: &str,
) -> Result<Ending, String> {
    let mut took_in = false;
    loop {
        match updates.recv().await {
            Ok(AgentRuntimeEvent::TookIn(id)) if id == item => took_in = true,
            Ok(AgentRuntimeEvent::Status(status)) if took_in => match status {
                Status::Idle => return Ok(Ending::Idle),
                Status::Interrupted => return Ok(Ending::Interrupted),
                Status::Failed(message) => return Ok(Ending::Failed(message)),
                Status::Answering | Status::Compacting => {}
            },
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => {
                return Err("sub-agent events were missed".into());
            }
            Err(RecvError::Closed) => {
                return Err("sub-agent closed before finishing".into());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InboxItem {
    Prompt(Vec<ContentBlock>),
}

pub struct AgentRuntime {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    history: History,
    configure: Configure,
    changes: broadcast::Sender<String>,
    agent: Agent<SenderInfo>,
    events: broadcast::Sender<AgentRuntimeEvent>,
    _wanted: loro::Subscription,
}

impl AgentRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "the open carries what a runtime is made of; a struct would name the same fields"
    )]
    pub(crate) async fn open(
        id: &str,
        store: Store,
        settings: Arc<Settings>,
        tools: Offered,
        changes: broadcast::Sender<String>,
        ride: Weak<Ride>,
        settle: bool,
    ) -> Result<Self, RideError> {
        let home = store
            .agent_home(id)
            .await?
            .ok_or_else(|| RideError::UnknownAgent { id: id.to_string() })?;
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
        // A busy state belongs to the instance running it. A reader's open
        // (a stream, a listing) never settles it, and neither does an open
        // during a lifecycle rebuild: the old instance may still be
        // answering, and cutting the state here would interrupt its run.
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!(
                "runtime open {id}: settle={settle} state={:?}",
                history.state()
            );
        }
        if settle
            && history.state().is_some_and(|state| state.is_busy())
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
        };
        let configure = Configure {
            id: id.to_string(),
            store: store.clone(),
            home: home.clone(),
            settings,
            tools,
            history: history.clone(),
            ride,
        };
        let agent = Kernel::new()
            .with_config(configure.clone())
            .with_module(host)
            .with_engine(Engine {
                settle_on_boot: settle,
            })
            .start()
            .await?;
        let wanted = wanted(&agent, &history);
        Ok(Self {
            id: id.to_string(),
            store,
            home,
            history,
            configure,
            changes,
            agent,
            events,
            _wanted: wanted,
        })
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn id(&self) -> &str {
        &self.id
    }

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

    pub async fn send(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
    ) -> Result<String, RideError> {
        self.send_as(item, sender, Uuid::now_v7()).await
    }

    pub async fn send_as(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
        as_id: Uuid,
    ) -> Result<String, RideError> {
        self.deliver(item, sender, as_id, false).await
    }

    /// A notice about work done elsewhere — a sub-agent's task ending: taken
    /// in like any turn, but it never wakes an agent the user stopped. What
    /// the user stopped stays stopped until the user speaks again; the notice
    /// waits in the inbox for that turn and is read with it.
    pub async fn notify(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
    ) -> Result<String, RideError> {
        self.deliver(item, sender, Uuid::now_v7(), true).await
    }

    async fn deliver(
        &self,
        item: InboxItem,
        sender: Option<SenderInfo>,
        as_id: Uuid,
        notification: bool,
    ) -> Result<String, RideError> {
        self.configure.config().await?;
        let ask = match item {
            InboxItem::Prompt(content) => Ask::Prompt(content, sender),
        };
        if !notification && matches!(self.history.state(), Some(Status::Interrupted)) {
            let _ = self.history.set_state(&Status::Answering);
        }
        self.agent
            .send_as(ask, as_id, notification)
            .await
            .map_err(|err| self.refused(err))
            .map(|id| id.to_string())
    }

    pub async fn interrupt(&self) -> bool {
        self.agent.interrupt().await
    }

    pub fn retain_inbox(&self, keep: std::collections::HashSet<uuid::Uuid>) {
        self.agent.retain_inbox(keep);
    }

    pub fn status(&self) -> Status {
        self.history.state().unwrap_or_else(|| self.agent.status())
    }

    pub fn context(&self) -> Option<Usage> {
        self.agent.context()
    }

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

    pub async fn last_active(&self) -> Result<Option<DateTime<Utc>>, RideError> {
        let at = self
            .agent
            .inspect(|agent| agent.history.last().map(|entry| entry.at))
            .await;
        at.map_err(|err| self.refused(err))
    }

    pub async fn watch(&self) -> Result<broadcast::Receiver<AgentRuntimeEvent>, RideError> {
        let events = self.events.clone();
        self.agent
            .inspect(move |_| events.subscribe())
            .await
            .map_err(|err| self.refused(err))
    }

    pub(super) async fn stop(&self) {
        self.agent.close().await;
        self.history.persisted().await;
    }

    fn refused(&self, err: AgentError) -> RideError {
        match err {
            AgentError::Closed => RideError::UnknownAgent {
                id: self.id.clone(),
            },
            err => err.into(),
        }
    }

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
        let agent = agent.clone();
        let history = history.clone();
        crate::platform::rt::spawn(async move {
            let Some(state) = history.state() else {
                return;
            };
            match state {
                Status::Interrupted => {
                    if !matches!(agent.status(), Status::Interrupted) {
                        agent.interrupt().await;
                    }
                }
                Status::Compacting => {
                    let _ = history.set_state(&Status::Answering);
                    let _ = agent.send(Ask::Compaction).await;
                }
                _ => {}
            }
        });
    })
}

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

impl ConfigModule<SenderInfo> for Configure {
    fn configure(&self) -> BoxFuture<'static, Result<Arc<AgentConfig<SenderInfo>>, String>> {
        let configure = self.clone();
        Box::pin(async move {
            configure
                .config_for_turn()
                .await
                .map_err(|err| err.to_string())
        })
    }
}

impl Configure {
    async fn config(&self) -> Result<Arc<AgentConfig<SenderInfo>>, RideError> {
        let row = record_at(&self.store, &self.home).await?;
        let subagent = row.parent_id.is_some();
        let system_prompt = if subagent {
            self.settings.subagent_system_prompt()
        } else {
            self.settings.system_prompt()
        };
        let model_name = row.model.clone().ok_or_else(|| RideError::NoModel {
            id: self.id.clone(),
        })?;
        self.build_config(model_name, row.effort, system_prompt, subagent)
            .await
    }

    async fn config_for_turn(&self) -> Result<Arc<AgentConfig<SenderInfo>>, RideError> {
        let row = record_at(&self.store, &self.home).await?;
        let subagent = row.parent_id.is_some();
        let system_prompt = if subagent {
            self.settings.subagent_system_prompt()
        } else {
            self.settings.system_prompt()
        };
        let model_name = row.model.clone().ok_or_else(|| RideError::NoModel {
            id: self.id.clone(),
        })?;
        let patched = crate::onion::turn_prepare(crate::ride::std::context::TurnPrepareContext {
            state: Vec::new(),
            agent_id: self.id.clone(),
            subagent,
            model: model_name,
            effort: row.effort,
            system_prompt,
        })
        .await
        .map_err(|err| crate::workspace::engine::AgentError::Unconfigured(err.message))?;
        self.build_config(
            patched.model,
            patched.effort,
            patched.system_prompt,
            subagent,
        )
        .await
    }

    async fn build_config(
        &self,
        model_name: String,
        effort: Option<String>,
        system_prompt: String,
        subagent: bool,
    ) -> Result<Arc<AgentConfig<SenderInfo>>, RideError> {
        let config = self.settings.config();
        let (_provider_name, provider_cfg, model) = config
            .model_with_provider_name(&model_name)
            .ok_or_else(|| RideError::UnknownModel {
                model: model_name.clone(),
            })?;
        let caller = Caller {
            agent_id: self.id.clone(),
            vision: model.sees_images(),
            subagent,
            cwd: None,
        };
        let provider: Arc<dyn ProviderModule> =
            Arc::new(AiProvider::new(provider_cfg.endpoint.clone()));
        let tools = (self.tools)(caller.clone(), self.history.clone());
        crate::onion::register_agent_tools(&self.id, tools);
        let catalog = crate::onion::tool_catalog(crate::ride::std::context::ToolCatalogContext {
            state: Vec::new(),
            agent_id: caller.agent_id.clone(),
            vision: caller.vision,
            subagent: caller.subagent,
            cwd: caller
                .cwd
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            specs: Vec::new(),
        })
        .await
        .map_err(|err| crate::workspace::engine::AgentError::Unconfigured(err.message))?;
        let tool_specs = catalog
            .specs
            .into_iter()
            .map(|spec| crate::ai::ToolSpec {
                name: spec.name.into(),
                description: spec.description.into(),
                input_schema: serde_json::from_str(&spec.input_schema_json)
                    .unwrap_or(schemars::schema::Schema::Bool(true)),
            })
            .collect();
        Ok(Arc::new(AgentConfig {
            provider,
            session: self.id.clone(),
            model: ModelConfig {
                effort: effort
                    .as_deref()
                    .and_then(Effort::from_name)
                    .filter(|effort| model.effort.contains(effort)),
                ..model.config(&model_name)
            },
            system_prompt: Some(system_prompt),
            tool_specs,
            compaction: CompactionConfig {
                instructions: prompts::COMPACTION.to_string(),
                context_window: model.context_length,
            },
            render: prompt::render,
            resolve_image: Some(self.image_resolver()),
            place_image: (!model.sees_images()).then(|| self.image_placer()),
            runtime_guard: None,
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
