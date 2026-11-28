//! One agent, from its first use until it is deleted: the [`AgentRuntime`]
//! it runs as, how what it does is written into its [`History`], what it
//! runs on, and who watches it.
//!
//! The shapes themselves — the conversation document, the history rows, the
//! inbox entries — are the conversation library's (`ride-std-conversation`);
//! what stays here is the runtime that drives them and the wire proxy that
//! drives the loop.

mod agent_wire;
mod compaction;
mod config;
mod drive;
pub(crate) mod history;
pub(crate) mod journal;
pub(crate) mod media;
mod prompt;
pub(crate) mod prompts;
mod session;
mod settings;

pub(crate) use journal::{LiveContext, LiveStatus, RuntimeHost};

pub use history::History;
pub use ride_std_conversation::status::Spent;
pub use ride_std_conversation::{
    Compaction, Conversation, Extra, InboxEntry, Notice, Prompt, RECOVERY_MAX_ATTEMPTS,
    RECOVERY_WINDOW_SECS, State,
};
pub use settings::Settings;

use crate::workspace::engine::{Ask, BootMode, PlaceImage, RecoveryAction, ResolveImage, Status};
use crate::workspace::ride::Ride;
use crate::workspace::store::model::agents;
use crate::workspace::store::{AGENT, Store};
use chrono::{DateTime, Utc};
use config::AgentConfigData;
use ride_std_conversation::error::RideError;
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, Effort, Usage};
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
    /// The local session: queue, recovery, and the history this runtime owns.
    session: Arc<std::sync::Mutex<session::Session>>,
    events: broadcast::Sender<AgentRuntimeEvent>,
    /// What a run last said its status and its context were: what this
    /// runtime reads while the document says nothing yet.
    status: LiveStatus,
    context: LiveContext,
    /// Set when the user stops the agent, speaks to it, or the document says
    /// interrupted. Stops the recovery a boot or a detach scheduled. Scheduling
    /// the resume of a detached turn clears it, because the words that set it
    /// are the turn being resumed.
    cancel_recovery: Arc<std::sync::atomic::AtomicBool>,
    _wanted: loro::Subscription,
}

impl AgentRuntime {
    pub(crate) async fn open(
        id: &str,
        store: Store,
        settings: Arc<Settings>,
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
            } else if let Err(err) = history.set_config(row.model.as_deref(), row.effort.as_deref())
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
        let decision = if settle {
            Boot::over(&history, disk_state.as_ref(), id)
        } else {
            Boot::ReadOnly
        };
        if let Err(err) = history.inbox_release_taken() {
            eprintln!("warning: agent {id} could not release its taken turns: {err}");
        }
        let events = broadcast::channel(UPDATES).0;
        let status: LiveStatus = Arc::new(Mutex::new(Status::Idle));
        let context: LiveContext = Arc::new(Mutex::new(None));
        let writing: LiveContext = Arc::new(Mutex::new(None));
        let host = RuntimeHost {
            agent_id: id.to_string(),
            history: history.clone(),
            events: events.clone(),
            changes: changes.clone(),
            status: status.clone(),
            context: context.clone(),
            writing: writing.clone(),
            writing_id: std::sync::Arc::new(Mutex::new(None)),
            tool_entries: std::sync::Arc::new(Mutex::new(std::collections::HashMap::new())),
        };
        let configure = Configure {
            id: id.to_string(),
            store: store.clone(),
            home: home.clone(),
            settings,
            ride: ride.clone(),
        };
        // Recovery belongs to the one that owns the document. The workspace
        // repairs a run a dead daemon left writing through its local session;
        // the turn loop only serves the resulting turns.
        let mut session_local = session::Session::new(history.clone(), status.clone(), writing);
        let recovery = session_local
            .recover_on_boot(decision.mode())
            .await
            .map_err(|err| RideError::Bus(format!("the history could not be repaired: {err}")))?;
        let session = Arc::new(std::sync::Mutex::new(session_local));
        crate::onion::register_agent_host(id, crate::onion::AgentHost { host });
        let cancel_recovery = Arc::new(std::sync::atomic::AtomicBool::new(false));
        finish_recovery(
            &session,
            &configure,
            &history,
            &events,
            &cancel_recovery,
            &decision,
            recovery,
        )
        .await;
        let wanted = wanted(
            session.clone(),
            configure.clone(),
            events.clone(),
            &history,
            &status,
            &cancel_recovery,
        );
        Ok(Self {
            id: id.to_string(),
            store,
            home,
            history,
            configure,
            changes,
            session,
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

    pub async fn send(&self, item: InboxItem, extra: Extra) -> Result<String, RideError> {
        self.send_as(item, extra, Uuid::now_v7()).await
    }

    pub async fn send_as(
        &self,
        item: InboxItem,
        extra: Extra,
        as_id: Uuid,
    ) -> Result<String, RideError> {
        self.deliver(item, extra, as_id, false).await
    }

    /// A notice about work done elsewhere — a sub-agent's task ending: taken
    /// in like any turn, but it never wakes an agent the user stopped. What
    /// the user stopped stays stopped until the user speaks again; the notice
    /// waits in the inbox for that turn and is read with it.
    pub async fn notify(&self, item: InboxItem, extra: Extra) -> Result<String, RideError> {
        self.deliver(item, extra, Uuid::now_v7(), true).await
    }

    async fn deliver(
        &self,
        item: InboxItem,
        extra: Extra,
        as_id: Uuid,
        notification: bool,
    ) -> Result<String, RideError> {
        self.configure.config().await?;
        let ask = match item {
            InboxItem::Prompt(content) => Ask::Prompt(content, extra),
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
        let id = {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.enqueue(ask, Some(as_id), notification)?
        };
        // A notice about work done elsewhere queues behind a turn but does
        // not wake an agent a person stopped: it waits for the person's next
        // words. A word addressed to the agent starts a run right away.
        let stopped = matches!(self.history.state(), Some(Status::Interrupted));
        if !notification || !stopped {
            let _ = self.changes.send(self.id.clone());
            self.kick();
        }
        Ok(id.to_string())
    }

    /// Start driving the queue if no run is in flight.
    fn kick(&self) {
        let busy = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running();
        if busy {
            return;
        }
        drive::spawn_drive(
            self.session.clone(),
            self.configure.clone(),
            self.events.clone(),
            self.id.clone(),
        );
    }

    pub async fn interrupt(&self) -> bool {
        // The stop outranks a turn a boot repaired and has not resumed yet:
        // it is not a run the agent can interrupt, so the document is told
        // here.
        self.cancel_recovery
            .store(true, std::sync::atomic::Ordering::Release);
        let running = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running();
        let maybe_run = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .run_id();
        if let Some(run_id) = maybe_run {
            let _ = agent_wire::cancel(&run_id).await;
        }
        if !running && self.history.state().is_some_and(|state| state.is_busy()) {
            let _ = self.history.set_state(&Status::Interrupted);
        }
        running
    }

    pub fn retain_inbox(&self, keep: std::collections::HashSet<uuid::Uuid>) {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain_inbox(keep);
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
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .writing_usage();
        let mut spent = self.history.spent();
        if let Some(live) = live {
            spent.add(live);
        }
        Ok(spent)
    }

    pub async fn last_active(&self) -> Result<Option<DateTime<Utc>>, RideError> {
        Ok(self.history.last_created_at())
    }

    pub async fn watch(&self) -> Result<broadcast::Receiver<AgentRuntimeEvent>, RideError> {
        Ok(self.events.subscribe())
    }

    pub(super) async fn stop(&self) {
        let maybe_run = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .run_id();
        if let Some(run_id) = maybe_run {
            let _ = agent_wire::cancel(&run_id).await;
        }
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .close();
        crate::onion::drop_agent_host(&self.id);
        crate::onion::drop_agent_images(&self.id);
        self.history.persisted().await;
    }

    /// Repairs and resumes the turn the agent module left `Detached` under this
    /// runtime: that module alone was swapped or unmounted while the turn ran,
    /// and this instance still owns the document, so it does what a boot does
    /// for a turn a dead daemon left writing — under the same breaker, since a
    /// module that cuts its turn again would only be swapped for another that
    /// does. The inbox is not touched: its taken marks belong to turns this
    /// instance still has queued.
    pub(crate) async fn resume_detached(&self) {
        let decision = Boot::over(&self.history, self.history.state().as_ref(), &self.id);
        // The repair writes through the history alone. It runs on a session of
        // its own, as a boot's does, so the live session's lock is never held
        // across an await.
        let mut repair = session::Session::new(
            self.history.clone(),
            self.status.clone(),
            std::sync::Arc::new(std::sync::Mutex::new(None)),
        );
        // The words that started this turn set the boot-recovery cancel when
        // they were taken in. They are the turn being resumed, not a newer
        // one to resume over, so clear the stale mark; a person who speaks or
        // stops while the repaired turn waits sets it again.
        self.cancel_recovery
            .store(false, std::sync::atomic::Ordering::Release);
        let recovery = match repair.recover_on_boot(decision.mode()).await {
            Ok(recovery) => recovery,
            Err(err) => {
                eprintln!(
                    "warning: agent {} detached turn was not repaired: {err}",
                    self.id
                );
                return;
            }
        };
        finish_recovery(
            &self.session,
            &self.configure,
            &self.history,
            &self.events,
            &self.cancel_recovery,
            &decision,
            recovery,
        )
        .await;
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
        {
            eprintln!("warning: agent {} config was not kept: {err}", self.id);
        }
    }
}

/// What the one who owns the document does once a run it found busy is
/// repaired — a boot over a turn a dead daemon left writing, this instance
/// over a turn the agent module left detached. The breaker's reason goes in
/// the document when the breaker settled the turn; rest is written when
/// there proved nothing to resume; otherwise the repaired turn is put on
/// disk first and scheduled through [`resume`].
async fn finish_recovery(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    history: &History,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    cancel_recovery: &Arc<std::sync::atomic::AtomicBool>,
    decision: &Boot,
    recovery: RecoveryAction,
) {
    if let Boot::Settle(Some(message)) = decision {
        // The workspace's settle wrote the record's stop; the document
        // says a run is not going on, and the reason is the record's to
        // carry.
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
                session.clone(),
                configure.clone(),
                history,
                events,
                cancel_recovery,
                recovery,
            );
        }
    }
}

fn wanted(
    session: Arc<std::sync::Mutex<session::Session>>,
    configure: Configure,
    events: broadcast::Sender<AgentRuntimeEvent>,
    history: &History,
    live: &LiveStatus,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
) -> loro::Subscription {
    let history = history.clone();
    let live = live.clone();
    let cancel = cancel.clone();
    let watching = history.clone();
    watching.subscribe_state(move || {
        let session = session.clone();
        let configure = configure.clone();
        let events = events.clone();
        let history = history.clone();
        let live = live.clone();
        let cancel = cancel.clone();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let Some(state) = history.state() else {
                return;
            };
            match state {
                Status::Interrupted => {
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                    let running = live.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if !matches!(running, Status::Interrupted) {
                        let maybe_run = session.lock().unwrap_or_else(|e| e.into_inner()).run_id();
                        if let Some(run_id) = maybe_run {
                            let _ = agent_wire::cancel(&run_id).await;
                        }
                    }
                }
                Status::Compacting => {
                    let item = Uuid::now_v7();
                    let (queued, already_running) = {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        if s.has_compaction_pending() {
                            return;
                        }
                        let running = s.running();
                        let ok = s.enqueue(Ask::Compaction, Some(item), true).is_ok();
                        (ok, running)
                    };
                    if queued {
                        if already_running {
                            // A turn is still writing: put the document back
                            // to Answering and let that turn carry on before
                            // the compaction takes over.
                            let _ = history.set_state(&Status::Answering);
                        }
                        drive::spawn_drive(
                            session.clone(),
                            configure.clone(),
                            events.clone(),
                            configure.id.clone(),
                        );
                    }
                }
                _ => {}
            }
        }));
    })
}

#[derive(Clone)]
pub(crate) struct Configure {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    settings: Arc<Settings>,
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

    /// What a turn in this conversation runs with, as the turn loop.s
    /// config frame answers: the model and the endpoint it streams from, the
    /// tools it may call, the compaction it folds by. The tool catalog is
    /// resolved here (the onion's rings both seen); the images a request
    /// carries resolve here too, by the frames the loop sends when it needs
    /// them.
    pub(crate) async fn config_data(
        &self,
    ) -> Result<AgentConfigData, ride_std_conversation::error::RideError> {
        let row = record_at(&self.store, &self.home).await?;
        let subagent = row.parent_id.is_some();
        let model_name = row.model.clone().ok_or_else(|| RideError::NoModel {
            id: self.id.clone(),
        })?;
        // The system prompt is recalled from every module that owns part of
        // it, on the make-instruction onion, then joined in chain order.
        use crate::ride::std_protocol::ext::MakeInstructionFrame;
        let recalled = crate::onion::build_instructions(MakeInstructionFrame {
            agent_id: self.id.clone(),
            subagent,
            model: model_name.clone(),
            effort: row.effort.clone(),
            instructions: Vec::new(),
        })
        .await;
        let system_prompt = recalled.instructions.join("\n\n");
        let patched =
            crate::onion::turn_prepare(crate::ride::std_protocol::ext::TurnPrepareFrame {
                agent_id: self.id.clone(),
                subagent,
                model: model_name.clone(),
                effort: row.effort.clone(),
                system_prompt,
            })
            .await
            .map_err(crate::workspace::engine::AgentError::Unconfigured)?;
        let config = self.settings.config();
        let (_provider_name, provider_cfg, model) = config
            .model_with_provider_name(&patched.model)
            .ok_or_else(|| RideError::UnknownModel {
                model: patched.model.clone(),
            })?;
        let resolve = self.image_resolver();
        let place = (!model.sees_images()).then(|| self.image_placer());
        crate::onion::register_agent_images(&self.id, crate::onion::AgentImages { resolve, place });
        // The catalog over the bus: this crate writes its own half, the
        // machine module's listener appends its tools on the same chain, and
        // an interceptor between them sees one catalog rather than two
        // halves passed out of band.
        let catalog =
            crate::ext_host::extend_catalog(&crate::ride::std_protocol::ext::ToolCatalogFrame {
                agent_id: self.id.clone(),
                vision: model.sees_images(),
                subagent,
                cwd: None,
                specs: crate::workspace::tools::specs(subagent),
            })
            .await;
        let tool_specs = catalog.specs;
        Ok(AgentConfigData {
            provider: provider_cfg.endpoint.clone(),
            model: ride_std_conversation::wit::ride::std_protocol::types::ModelConfig {
                effort: patched
                    .effort
                    .as_deref()
                    .and_then(Effort::from_name)
                    .filter(|effort| model.effort.contains(effort)),
                ..model.config(&patched.model)
            },
            session: self.id.clone(),
            system_prompt: Some(patched.system_prompt),
            tool_specs,
            compaction: crate::workspace::engine::CompactionConfig {
                instructions: prompts::COMPACTION.to_string(),
                context_window: model.context_length,
                // Only ask for an effort this model accepts; never guess.
                effort: model.effort.contains(&Effort::Low).then_some(Effort::Low),
            },
            places_images: !model.sees_images(),
            subagent,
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
    /// How to stand over a run the document says is `state`. One that is
    /// still going is counted against the breaker: resumed while the breaker
    /// allows it, settled with the breaker's reason once it does not. A
    /// document that is not busy is settled with nothing to say.
    fn over(history: &History, state: Option<&Status>, id: &str) -> Self {
        let Some(state) = state.filter(|state| state.is_busy()) else {
            return Self::Settle(None);
        };
        match history.record_recovery_attempt(Utc::now().timestamp()) {
            Ok(true) => Self::Recover {
                was_compacting: matches!(state, Status::Compacting),
            },
            Ok(false) => Self::Settle(Self::breaker_message()),
            Err(err) => {
                eprintln!("warning: agent {id} recovery was not counted: {err}");
                Self::Settle(Self::breaker_message())
            }
        }
    }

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
    session: Arc<std::sync::Mutex<session::Session>>,
    configure: Configure,
    history: &History,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
    recovery: RecoveryAction,
) {
    let history = history.clone();
    let events = events.clone();
    let cancel = cancel.clone();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        crate::platform::rt::sleep(std::time::Duration::from_millis(recovery_delay_ms())).await;
        // An instance that began retiring during the grace period leaves the
        // turn to its successor, the document still saying it is going on.
        if cancel.load(std::sync::atomic::Ordering::Acquire)
            || matches!(history.state(), Some(Status::Interrupted))
            || crate::server::is_retiring()
        {
            return;
        }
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
        {
            let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
            if s.enqueue(ask, Some(item), true).is_err() {
                return;
            }
        }
        // Drive the recovered turn on this session.
        drive::spawn_drive(
            session.clone(),
            configure.clone(),
            events.clone(),
            configure.id.clone(),
        );
    }));
}
