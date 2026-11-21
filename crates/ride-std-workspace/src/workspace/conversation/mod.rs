//! One agent, from its first use until it is deleted: the [`AgentRuntime`]
//! it runs as, how what it does is written into its [`History`], what it
//! runs on, and who watches it.
//!
//! The shapes themselves — the conversation document, the history rows, the
//! inbox entries — are the conversation library's (`ride-std-conversation`);
//! what stays here is the runtime that drives them and the wire proxy that
//! drives the loop.

mod journal;
mod prompt;
mod settings;

pub(crate) use journal::{LiveContext, LiveStatus, RuntimeHost};

pub use ride_std_conversation::{
    Compaction, Conversation, History, InboxEntry, Notice, Prompt, RECOVERY_MAX_ATTEMPTS,
    RECOVERY_WINDOW_SECS, RecordRead, Sender, SenderInfo, Spent, State,
};
#[allow(unused_imports, reason = "kept beside the runtime that reads it")]
use settings as settings_mod;
pub use settings::Settings;

use crate::workspace::engine::{Ask, BootMode, PlaceImage, RecoveryAction, ResolveImage, Status};
use crate::workspace::error::RideError;
use crate::workspace::ride::Ride;
use crate::workspace::store::model::agents;
use crate::workspace::store::{AGENT, Store};
use crate::workspace::tools::{Caller, Offered};
use chrono::{DateTime, Utc};
use ride_std_conversation::prompts;
use ride_std_core::channel::AgentConfigData;
use ride_std_core::types::BusError;
use ride_std_core::types::{ContentBlock, Effort, Usage};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, Weak};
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
    /// The conversation's agent, as the wire spells it: a proxy whose every
    /// method is one frame to the agent module's loop.
    agent: AgentProxy,
    events: broadcast::Sender<AgentRuntimeEvent>,
    /// What a run last said its status and its context were: what this
    /// runtime reads while the document says nothing yet.
    status: LiveStatus,
    context: LiveContext,
    /// Set once the recovery a boot scheduled may no longer run: the user
    /// stopped the agent, spoke to it, or the document says interrupted.
    cancel_recovery: Arc<std::sync::atomic::AtomicBool>,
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
        // (a stream, a listing) never touches it, and neither does an open
        // during a lifecycle rebuild: the old instance may still be
        // answering, and cutting the state here would interrupt its run. A
        // cold boot reads an abandoned run as its own — repaired and
        // resumed, or settled when the breaker says a restart would only
        // happen again.
        let disk_state = history.state();
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("runtime open {id}: settle={settle} state={disk_state:?}");
        }
        let decision = match (settle, disk_state.as_ref()) {
            (false, _) => Boot::ReadOnly,
            (true, Some(state)) if state.is_busy() => {
                match history.record_recovery_attempt(Utc::now().timestamp()) {
                    Ok(true) => Boot::Recover {
                        was_compacting: matches!(state, Status::Compacting),
                    },
                    Ok(false) => Boot::Settle(Boot::breaker_message()),
                    Err(err) => {
                        eprintln!("warning: agent {id} recovery was not counted: {err}");
                        Boot::Settle(Boot::breaker_message())
                    }
                }
            }
            (true, _) => Boot::Settle(None),
        };
        if let Err(err) = history.inbox_release_taken().await {
            eprintln!("warning: agent {id} could not release its taken turns: {err}");
        }
        let events = broadcast::channel(UPDATES).0;
        let status: LiveStatus = Arc::new(Mutex::new(Status::Idle));
        let context: LiveContext = Arc::new(Mutex::new(None));
        let host = RuntimeHost {
            agent_id: id.to_string(),
            history: history.clone(),
            events: events.clone(),
            changes: changes.clone(),
            status: status.clone(),
            context: context.clone(),
        };
        let configure = Configure {
            id: id.to_string(),
            store: store.clone(),
            home: home.clone(),
            settings,
            tools,
            history: history.clone(),
            ride: ride.clone(),
        };
        // The loop runs in the agent module now: read what it goes on from,
        // hold it out for the frames it will send, and tell it to start.
        // The boot answers once the run it recovered is settled, so what
        // this runtime reads of the agent stands whole before anyone drives
        // it.
        let seed = host
            .boot_entries()
            .await
            .map_err(|err| RideError::Bus(format!("the history could not be read: {err}")))?;
        crate::onion::register_agent_host(
            id,
            crate::onion::AgentHost {
                host,
                configure: configure.clone(),
            },
        );
        let (agent, recovery) = match AgentProxy::boot(id, seed, decision.mode()).await {
            Ok(booted) => booted,
            Err(err) => {
                crate::onion::drop_agent_host(id);
                return Err(err);
            }
        };
        let cancel_recovery = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Boot::Settle(Some(message)) = &decision {
            // The agent module noted why in the history; the document says a
            // run is not going on, and the reason is the record's to carry.
            let _ = history.set_state(&Status::Failed(message.clone()));
            history.persisted().await;
        }
        match recovery {
            RecoveryAction::None => {
                // A boot that read a busy run as its own and found nothing to
                // resume would otherwise leave the document saying a run is
                // going that nobody is doing: a screen waits for a reply that
                // will never come, and every restart counts against the
                // breaker for a turn there was never anything to resume.

                if matches!(decision, Boot::Recover { .. }) {
                    let _ = history.set_state(&Status::Idle);
                    let _ = history.reset_recovery_attempts();
                    history.persisted().await;
                }
            }
            recovery => {
                // What the boot repaired is on disk before the turn is
                // resumed: a resume that dies the way the last one did must
                // not find the history back where it started.
                history.persisted().await;
                resume(
                    &agent,
                    &history,
                    &configure,
                    &events,
                    &cancel_recovery,
                    recovery,
                    Boot::owner_of(&row, ride.clone()),
                );
            }
        }
        let wanted = wanted(&agent, &history, &status, &cancel_recovery);
        Ok(Self {
            id: id.to_string(),
            store,
            home,
            history,
            configure,
            changes,
            agent,
            events,
            status,
            context,
            cancel_recovery,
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
        if !notification {
            // Words addressed to the agent are a person taking the
            // conversation in hand: no repaired turn is resumed over them,
            // and whatever stretch of restarts came before this is over.
            self.cancel_recovery
                .store(true, std::sync::atomic::Ordering::Release);
            let _ = self.history.reset_recovery_attempts();
            if matches!(self.history.state(), Some(Status::Interrupted)) {
                let _ = self.history.set_state(&Status::Answering);
            }
        }
        self.agent
            .send_as(ask, as_id, notification)
            .await
            .map_err(|err| self.refused(err))
            .map(|id| id.to_string())
    }

    pub async fn interrupt(&self) -> bool {
        // The stop outranks a turn a boot repaired and has not resumed yet:
        // it is not a run the agent can interrupt, so the document is told
        // here.
        self.cancel_recovery
            .store(true, std::sync::atomic::Ordering::Release);
        let running = self.agent.interrupt().await;
        if !running && self.history.state().is_some_and(|state| state.is_busy()) {
            let _ = self.history.set_state(&Status::Interrupted);
        }
        running
    }

    pub fn retain_inbox(&self, keep: std::collections::HashSet<uuid::Uuid>) {
        self.agent.retain_inbox(keep);
    }

    pub fn status(&self) -> Status {
        self.history.state().unwrap_or_else(|| {
            self.status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }

    /// Whether a run is in flight *here, now*: what the instance retiring
    /// waits out. The document is the wrong side of this question — it keeps
    /// saying `answering` until the next boot reads it, which is exactly what
    /// makes a resume possible — so the answer is the live status the run's
    /// own frames keep current.
    pub(crate) fn is_running(&self) -> bool {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_busy()
    }

    pub fn context(&self) -> Option<Usage> {
        *self.context.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub async fn spent(&self) -> Result<Spent, RideError> {
        let live = self
            .agent
            .writing_usage()
            .await
            .map_err(|err| self.refused(err))?;
        let mut spent = self.history.spent();
        if let Some(live) = live {
            spent.add(live);
        }
        Ok(spent)
    }

    pub async fn last_active(&self) -> Result<Option<DateTime<Utc>>, RideError> {
        self.agent
            .last_entry_at()
            .await
            .map_err(|err| self.refused(err))
    }

    pub async fn watch(&self) -> Result<broadcast::Receiver<AgentRuntimeEvent>, RideError> {
        Ok(self.events.subscribe())
    }

    pub(super) async fn stop(&self) {
        self.agent.close().await;
        crate::onion::drop_agent_host(&self.id);
        crate::onion::drop_agent_images(&self.id);
        self.history.persisted().await;
    }

    fn refused(&self, err: BusError) -> RideError {
        if err.code == "not_found" {
            // A conversation the agent module is not running: a closed
            // agent, read as the unknown agent it now is.
            return RideError::UnknownAgent {
                id: self.id.clone(),
            };
        }
        RideError::Bus(err.message)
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

fn wanted(
    agent: &AgentProxy,
    history: &History,
    live: &LiveStatus,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
) -> loro::Subscription {
    let agent = agent.clone();
    let history = history.clone();
    let live = live.clone();
    let cancel = cancel.clone();
    let watching = history.clone();
    watching.subscribe_state(move || {
        let agent = agent.clone();
        let history = history.clone();
        let live = live.clone();
        let cancel = cancel.clone();
        crate::platform::rt::spawn(async move {
            let Some(state) = history.state() else {
                return;
            };
            match state {
                Status::Interrupted => {
                    // A stop is read here too: a turn a boot repaired must
                    // not be resumed over it.
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                    let running = live.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if !matches!(running, Status::Interrupted) {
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

/// One conversation's agent, as the wire spells it. Every method is one
/// frame to the agent module's loop: the boot that starts it, the turns and
/// the stop the conversation drives it by, and the two reads (`spent`'s
/// live usage, `last_active`'s last entry) that only the run in flight can
/// answer. A frame the loop refuses comes back as a
/// [`BusError`](ride_std_core::channel::BusError); one the bus
/// cannot deliver at all reads as a closed agent.
#[derive(Clone)]
pub(crate) struct AgentProxy {
    id: String,
}

impl AgentProxy {
    /// Starts the conversation's loop in the agent module: the seed this
    /// workspace read from the store, and how this boot stands over a run the
    /// document left writing. The boot answers once the recovered run stands
    /// whole.
    async fn boot(
        id: &str,
        seed: Vec<ride_std_core::engine::Entry<SenderInfo>>,
        boot_mode: BootMode,
    ) -> Result<(Self, RecoveryAction), RideError> {
        use ride_std_core::channel::{AgentBootReply, AgentBootRequest};
        let request = AgentBootRequest {
            agent_id: id.to_string(),
            seed,
            boot_mode,
        };
        let reply: Result<AgentBootReply, BusError> =
            frame("ride-std::agent::boot", &request).await;
        let reply = reply.map_err(|err| RideError::Bus(err.message))?;
        Ok((Self { id: id.to_string() }, reply.recovery))
    }

    async fn send(&self, ask: Ask<SenderInfo>) -> Result<Uuid, BusError> {
        self.send_as(ask, Uuid::now_v7(), false).await
    }

    async fn send_as(
        &self,
        ask: Ask<SenderInfo>,
        as_id: Uuid,
        notification: bool,
    ) -> Result<Uuid, BusError> {
        use ride_std_core::channel::{AgentSendReply, AgentSendRequest};
        let reply: AgentSendReply = frame(
            "ride-std::agent::send",
            &AgentSendRequest {
                agent_id: self.id.clone(),
                ask,
                as_id: Some(as_id),
                notification,
            },
        )
        .await?;
        Ok(reply.id)
    }

    async fn interrupt(&self) -> bool {
        use ride_std_core::channel::{AgentInterruptReply, AgentInterruptRequest};
        let reply: Result<AgentInterruptReply, BusError> = frame(
            "ride-std::agent::interrupt",
            &AgentInterruptRequest {
                agent_id: self.id.clone(),
            },
        )
        .await;
        reply.map(|answered| answered.running).unwrap_or(false)
    }

    fn retain_inbox(&self, keep: std::collections::HashSet<uuid::Uuid>) {
        use ride_std_core::channel::AgentRetainInboxRequest;
        let id = self.id.clone();
        let request = AgentRetainInboxRequest {
            agent_id: id.clone(),
            keep: keep.into_iter().collect(),
        };
        crate::platform::rt::spawn(async move {
            let _: Result<ride_std_core::channel::AgentAck, BusError> =
                frame("ride-std::agent::retain-inbox", &request).await;
        });
    }

    /// What the provider last counted of the answer being written: the part
    /// of `spent` only the run in flight knows.
    async fn writing_usage(&self) -> Result<Option<Usage>, BusError> {
        use ride_std_core::channel::{AgentInspect, AgentInspectRequest, AgentWritingUsageReply};
        let reply: AgentWritingUsageReply = frame(
            "ride-std::agent::inspect",
            &AgentInspectRequest {
                agent_id: self.id.clone(),
                what: AgentInspect::WritingUsage,
            },
        )
        .await?;
        Ok(reply.usage)
    }

    /// When the history's last entry stands: `last_active`'s answer.
    async fn last_entry_at(&self) -> Result<Option<DateTime<Utc>>, BusError> {
        use ride_std_core::channel::{AgentInspect, AgentInspectRequest, AgentLastEntryAtReply};
        let reply: AgentLastEntryAtReply = frame(
            "ride-std::agent::inspect",
            &AgentInspectRequest {
                agent_id: self.id.clone(),
                what: AgentInspect::LastEntryAt,
            },
        )
        .await?;
        Ok(reply.at)
    }

    async fn close(&self) {
        use ride_std_core::channel::{AgentAck, AgentCloseRequest};
        let request = AgentCloseRequest {
            agent_id: self.id.clone(),
        };
        let ack: Result<AgentAck, BusError> = frame("ride-std::agent::close", &request).await;
        let _ = ack;
    }
}

/// One frame, out and back: the request encoded in an envelope, the reply
/// read off the context — its payload, or the refusal the far side wrote.
async fn frame<T: serde::de::DeserializeOwned>(
    channel: &str,
    request: &impl serde::Serialize,
) -> Result<T, BusError> {
    use ride_std_core::channel::Envelope;
    use ride_std_core::types::BusError;

    let envelope = Envelope::carrying(request).map_err(|err| BusError::internal(err.message))?;
    let bytes = envelope.encode().map_err(BusError::internal)?;
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ctx.set_value("frame", bytes.as_slice());
    crate::ride::kernel::ride_network_host::emit(channel.to_string(), &ctx)
        .await
        .map_err(|err| BusError::new("bus_refused", err))?;
    if let Some(err) = ctx.get_value("error") {
        let refused: BusError =
            serde_json::from_slice(&err).map_err(|e| BusError::internal(e.to_string()))?;
        return Err(refused);
    }
    let raw = ctx
        .get_value("response")
        .ok_or_else(|| BusError::internal(format!("`{channel}` wrote no response")))?;
    let envelope = Envelope::decode(&raw).map_err(BusError::internal)?;
    envelope.into_result::<T>()
}

#[derive(Clone)]
pub(crate) struct Configure {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    settings: Arc<Settings>,
    tools: Offered,
    history: History,
    ride: Weak<Ride>,
}

impl Configure {
    /// Whether the conversation can run a turn at all: the model it names
    /// exists in the workspace's config. What a turn actually runs with is
    /// `config_data`'s answer, resolved when the loop asks.
    async fn config(&self) -> Result<(), RideError> {
        let row = record_at(&self.store, &self.home).await?;
        let model_name = row.model.ok_or_else(|| RideError::NoModel {
            id: self.id.clone(),
        })?;
        let config = self.settings.config();
        config
            .model_with_provider_name(&model_name)
            .ok_or_else(|| RideError::UnknownModel { model: model_name })?;
        Ok(())
    }

    /// What a turn in this conversation runs with, as the agent module's
    /// config frame answers: the model and the endpoint it streams from, the
    /// tools it may call, the compaction it folds by. The tool catalog is
    /// resolved here (the onion's rings both seen); the images a request
    /// carries resolve here too, by the frames the loop sends when it needs
    /// them.
    pub(crate) async fn config_data(
        &self,
    ) -> Result<AgentConfigData, crate::workspace::error::RideError> {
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
            model: model_name.clone(),
            effort: row.effort.clone(),
            system_prompt,
        })
        .await
        .map_err(|err| crate::workspace::engine::AgentError::Unconfigured(err.message))?;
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
        let tools = (self.tools)(caller.clone(), self.history.clone());
        crate::onion::register_agent_tools(&self.id, tools);
        crate::onion::register_agent_history(&self.id, self.history.clone());
        let resolve = self.image_resolver();
        let place = (!model.sees_images()).then(|| self.image_placer());
        crate::onion::register_agent_images(&self.id, crate::onion::AgentImages { resolve, place });
        // The catalog over the bus: this crate writes its own half, the
        // machine module's listener appends its tools on the same chain, and
        // an interceptor between them sees one catalog rather than two
        // halves passed out of band.
        let catalog = crate::channel_dispatch::emit_slice(
            "ride-std::core::tool-catalog",
            crate::ride::std::context::ToolCatalogContext {
                state: Vec::new(),
                agent_id: caller.agent_id.clone(),
                vision: caller.vision,
                subagent: caller.subagent,
                cwd: caller
                    .cwd
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
                specs: Vec::new(),
            },
        )
        .await
        .map_err(|err| crate::workspace::engine::AgentError::Unconfigured(err.message))?;
        let tool_specs = catalog
            .specs
            .into_iter()
            .map(|spec| ride_std_core::types::ToolSpec {
                name: spec.name.into(),
                description: spec.description.into(),
                input_schema: serde_json::from_str(&spec.input_schema_json)
                    .unwrap_or(schemars::schema::Schema::Bool(true)),
            })
            .collect();
        Ok(AgentConfigData {
            provider: provider_cfg.endpoint.clone(),
            model: ride_std_core::types::ModelConfig {
                effort: patched
                    .effort
                    .as_deref()
                    .and_then(Effort::from_name)
                    .filter(|effort| model.effort.contains(effort)),
                ..model.config(&model_name)
            },
            session: self.id.clone(),
            system_prompt: Some(patched.system_prompt),
            tool_specs,
            compaction: ride_std_core::engine::CompactionConfig {
                instructions: prompts::COMPACTION.to_string(),
                context_window: model.context_length,
            },
            places_images: !model.sees_images(),
        })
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

/// How this open stands over a run the document left writing, and — when it
/// settles one — what a person is told of the stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Boot {
    /// A reader's open, or a hot swap's: the run belongs to another
    /// instance.
    ReadOnly,
    /// Settled without resuming: a document that was not busy, or one whose
    /// breaker tripped — which says why, so the screen does.
    Settle(Option<String>),
    /// Repaired and resumed, `was_compacting` naming the turn to run.
    Recover { was_compacting: bool },
}

impl Boot {
    fn mode(&self) -> BootMode {
        match self {
            Self::ReadOnly => BootMode::ReadOnly,
            Self::Settle(reason) => BootMode::Settle {
                reason: reason.clone(),
            },
            Self::Recover { was_compacting } => BootMode::Recover {
                was_compacting: *was_compacting,
            },
        }
    }

    /// The ride, its parent, and its own name, for a sub-agent: the three
    /// things a report on a recovered task needs. A person's own agent has
    /// nobody to report to.
    fn owner_of(row: &agents::Model, ride: Weak<Ride>) -> Option<(Weak<Ride>, String, String)> {
        let parent = row.parent_id.clone()?;
        Some((ride, parent, row.name.clone()))
    }

    /// Why a run is not resumed, when the breaker is what stopped it.
    fn breaker_message() -> Option<String> {
        Some(format!(
            "auto-recovery paused after {RECOVERY_MAX_ATTEMPTS} restarts within {} minutes",
            RECOVERY_WINDOW_SECS / 60
        ))
    }
}

/// How long a repaired turn waits before it is resumed: a window in which a
/// person who did not want it resumed can still stop it, and one a test
/// shortens through `RIDE_RECOVERY_DELAY_MS`.
const RECOVERY_DELAY_MS: u64 = 2_000;

fn recovery_delay_ms() -> u64 {
    std::env::var("RIDE_RECOVERY_DELAY_MS")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(RECOVERY_DELAY_MS)
}

/// Schedules the turn a boot repaired: after a grace period in which a
/// person can still stop it, the conversation is driven on from the history
/// the boot left. A sub-agent's own recovery is reported to its owner, the
/// way the task that started it would have been.
fn resume(
    agent: &AgentProxy,
    history: &History,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
    recovery: RecoveryAction,
    owner: Option<(Weak<Ride>, String, String)>,
) {
    let agent = agent.clone();
    let history = history.clone();
    let configure = configure.clone();
    let cancel = cancel.clone();
    let updates = events.subscribe();
    crate::platform::rt::spawn(async move {
        crate::platform::rt::sleep(std::time::Duration::from_millis(recovery_delay_ms())).await;
        if cancel.load(std::sync::atomic::Ordering::Acquire)
            || matches!(history.state(), Some(Status::Interrupted))
        {
            // A person took the conversation in hand while the turn waited to
            // go on, and the document already says what they did: a stop is
            // written by `interrupt` or by the wish a client leaves, and any
            // other message starts a turn of their own. Writing anything here
            // would overwrite that turn — an `interrupted` over a reply in
            // flight is the wish to stop it, and the run would be cut.
            return;
        }
        // The model the turn ran on may be gone from the config since: a
        // resume over it would fail on every retry and count against the
        // breaker, so the reason is written down instead.
        if let Err(err) = configure.config().await {
            let _ = history.set_state(&Status::Failed(err.to_string()));
            return;
        }
        let ask = match recovery {
            RecoveryAction::ResumeAnswering => Ask::Resume,
            RecoveryAction::ResumeCompacting => Ask::Compaction,
            RecoveryAction::None => return,
        };
        let item = Uuid::now_v7();
        let Ok(id) = agent.send_as(ask, item, true).await else {
            eprintln!("warning: a recovered turn was not resumed");
            return;
        };
        if let Some((ride, owner, name)) = owner {
            crate::workspace::tools::built_in::spawn_report_on_finish(
                ride,
                owner,
                name,
                "recovered".to_string(),
                updates,
                id.to_string(),
                None,
            );
        }
    });
}
