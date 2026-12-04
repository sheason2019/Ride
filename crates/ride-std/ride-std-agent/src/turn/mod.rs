//! One agent, from its first use until it is deleted: the [`AgentRuntime`] it
//! runs as, how what it does is written into its [`History`], what it runs on,
//! and who watches it.
//!
//! The turn loop, the queue and the recovery breaker are all in this crate
//! now, so a run is a call here rather than a chain of frames to another wasm:
//! the driver takes a turn off the queue, the loop streams it, and the fold
//! writes each step back into the document as it lands.

pub(crate) mod compaction;
pub(crate) mod drive;
pub(crate) mod journal;
pub(crate) mod media;
pub(crate) mod session;

pub(crate) use drive::last_answer;
pub(crate) use journal::{LiveContext, LiveStatus, RuntimeHost};

pub use crate::doc::status::{AgentView, Spent};
pub use crate::persist::History;
pub(crate) use crate::persist::close_cold_document;

use crate::config::Settings;
use crate::doc::status::{AgentRecord, Status};
use crate::engine::{Ask, BootMode, PlaceImage, RecoveryAction, ResolveImage};
use crate::media::Media;
use crate::ride::std_provider::types::{
    ContentBlock, Effort, ModelConfig, ProviderConfig, ToolSpec, Usage,
};
use crate::store::{AGENT, Store, StoreError};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

const UPDATES: usize = 1024;

/// What a conversation's turns run with, resolved once by the driver from the
/// row, the provider table and the extensions' catalogs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentConfigData {
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) tool_specs: Vec<ToolSpec>,
    pub(crate) compaction: crate::engine::CompactionConfig,
    /// Whether the model cannot see images and a placer should turn each into
    /// the note naming its file.
    pub(crate) places_images: bool,
    pub(crate) subagent: bool,
}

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
}

pub(crate) struct OpenArgs {
    pub id: String,
    pub store: Store,
    pub media: Media,
    pub settings: Arc<Settings>,
    pub changes: broadcast::Sender<String>,
    pub agents: Weak<crate::agents::Agents>,
    pub settle: bool,
}

impl AgentRuntime {
    pub(crate) async fn open(args: OpenArgs) -> Result<Self, StoreError> {
        let OpenArgs {
            id,
            store,
            media,
            settings,
            changes,
            agents,
            settle,
        } = args;
        let home = store
            .agent_home(&id)
            .ok_or_else(|| StoreError::UnknownAgent { id: id.clone() })?;
        let history = History::open(&home, &id, settle).await?;
        let row = crate::store::record_at(&store, &home).await?;
        if let Err(err) = history
            .set_config(row.model.as_deref(), row.effort.as_deref())
            .await
        {
            eprintln!("warning: agent {id} config was not kept: {err}");
        }
        // A busy state belongs to the instance running it. A reader's open (a
        // stream, a listing) never touches it, and neither does an open during
        // a lifecycle rebuild: the old instance may still be answering, and
        // cutting the state here would interrupt its run. A cold boot reads an
        // abandoned run as its own — repaired and resumed, or settled when the
        // breaker says a restart would only happen again.
        let disk_state = history.state().await;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("runtime open {id}: settle={settle} state={disk_state:?}");
        }
        let decision = if settle {
            BootMode::over(&history, disk_state.as_ref(), &id).await
        } else {
            BootMode::ReadOnly
        };
        let events = broadcast::channel(UPDATES).0;
        let status: LiveStatus = Arc::new(Mutex::new(Status::Idle));
        let context: LiveContext = Arc::new(Mutex::new(None));
        let writing: LiveContext = Arc::new(Mutex::new(None));
        let host = Arc::new(RuntimeHost {
            agent_id: id.clone(),
            history: history.clone(),
            events: events.clone(),
            changes: changes.clone(),
            status: status.clone(),
            context: context.clone(),
            writing: writing.clone(),
            writing_id: Arc::new(Mutex::new(None)),
            tool_entries: Arc::new(Mutex::new(std::collections::HashMap::new())),
            media,
            store: store.clone(),
            home: home.clone(),
        });
        let configure = Configure {
            id: id.clone(),
            store: store.clone(),
            home: home.clone(),
            settings,
            agents,
            host: host.clone(),
        };
        // Recovery belongs to the one that owns the document. The runtime
        // repairs a run a dead daemon left writing through its local session;
        // the turn loop only serves the resulting turns.
        let mut session_local = session::Session::new(history.clone(), status.clone(), writing);
        let recovery = session_local
            .recover_on_boot(decision.clone())
            .await
            .map_err(|err| StoreError::Bus(format!("the history could not be repaired: {err}")))?;
        let session = Arc::new(std::sync::Mutex::new(session_local));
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
        let runtime = Self {
            id,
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
        };
        if settle {
            runtime.resume_inbox().await;
        }
        Ok(runtime)
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn record(&self) -> Result<AgentRecord, StoreError> {
        crate::store::record_at(&self.store, &self.home).await
    }

    /// Applies a change to the agent's row and keeps the document's config in
    /// step with it.
    pub(crate) async fn update(
        &self,
        change: impl FnOnce(&mut AgentRecord),
    ) -> Result<(), StoreError> {
        self.store
            .modify(&self.home.join(AGENT), |agent| {
                change(agent);
                Ok(())
            })
            .await?
            .ok_or_else(|| StoreError::UnknownAgent {
                id: self.id.clone(),
            })?;
        self.publish_config().await;
        let _ = self.changes.send(self.id.clone());
        Ok(())
    }

    pub async fn send(
        &self,
        content: Vec<ContentBlock>,
        extra: crate::doc::Extra,
    ) -> Result<String, StoreError> {
        self.deliver(content, extra, Uuid::now_v7(), false).await
    }

    /// A notice about work done elsewhere — a sub-agent's task ending: taken
    /// in like any turn, but it never wakes an agent the user stopped. What
    /// the user stopped stays stopped until the user speaks again; the notice
    /// waits in the inbox for that turn and is read with it.
    pub async fn notify(
        &self,
        content: Vec<ContentBlock>,
        extra: crate::doc::Extra,
    ) -> Result<String, StoreError> {
        self.deliver(content, extra, Uuid::now_v7(), true).await
    }

    async fn deliver(
        &self,
        content: Vec<ContentBlock>,
        extra: crate::doc::Extra,
        as_id: Uuid,
        notification: bool,
    ) -> Result<String, StoreError> {
        let entry = crate::doc::InboxEntry {
            id: as_id,
            role: crate::ride::std_provider::types::Role::User,
            content: content.clone(),
            sent_at: Utc::now(),
            extra: extra.clone(),
            taken: None,
            notification,
        };
        self.history.inbox_append(&entry).await?;
        match self.configure.config().await {
            Ok(_) => {}
            Err(StoreError::NoModel { .. }) => {
                // An agent without a model keeps the message in its inbox
                // until a model is assigned or the user withdraws it.
                self.history.persisted().await;
                let _ = self.changes.send(self.id.clone());
                return Ok(as_id.to_string());
            }
            Err(err) => {
                let _ = self.history.inbox_remove(&as_id.to_string()).await;
                return Err(err);
            }
        }
        if !notification {
            // Words addressed to the agent are a person taking the
            // conversation in hand: no repaired turn is resumed over them, and
            // whatever stretch of restarts came before this is over.
            self.cancel_recovery
                .store(true, std::sync::atomic::Ordering::Release);
            let _ = self.history.reset_recovery_attempts().await;
            if !matches!(self.history.state().await, Some(Status::Answering)) {
                let _ = self.history.set_state(&Status::Answering).await;
            }
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = Status::Answering;
        }
        let id = {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.enqueue(Ask::Prompt(content, extra), Some(as_id), notification)?
        };
        let stopped = matches!(self.history.state().await, Some(Status::Interrupted));
        if !notification || !stopped {
            let _ = self.changes.send(self.id.clone());
            self.kick();
        }
        Ok(id.to_string())
    }

    /// Re-enqueues any inbox turns left waiting (after a restart, or once a
    /// model is assigned to an agent that already had queued messages).
    pub(crate) async fn resume_inbox(&self) {
        if self.configure.config().await.is_err() {
            return;
        }
        let entries = self.history.inbox().await;
        if entries.is_empty() {
            return;
        }
        let stopped = matches!(self.history.state().await, Some(Status::Interrupted));
        let mut wake = false;
        {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            let active = session.active_item();
            for entry in entries {
                if Some(entry.id) == active {
                    continue;
                }
                if !entry.notification || !stopped {
                    wake = true;
                }
                let _ = session.enqueue(
                    Ask::Prompt(entry.content, entry.extra),
                    Some(entry.id),
                    entry.notification,
                );
            }
        }
        if wake {
            let _ = self.changes.send(self.id.clone());
            self.kick();
        }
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
        );
    }

    /// Stops any in-flight run or recovery, settling the conversation as
    /// interrupted.
    pub(crate) async fn interrupt(&self) {
        self.cancel_recovery
            .store(true, std::sync::atomic::Ordering::Release);
        let maybe_run = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .run_id();
        if let Some(run_id) = maybe_run {
            crate::cancel::cancel(&run_id);
            return;
        }
        if !matches!(self.history.state().await, Some(Status::Interrupted)) {
            let _ = self.history.set_state(&Status::Interrupted).await;
            self.history.persisted().await;
        }
        self.configure.host().notify_status(Status::Interrupted);
        let _ = self
            .events
            .send(AgentRuntimeEvent::Status(Status::Interrupted));
    }

    /// Queues a manual compaction, starting it immediately if idle.
    pub(crate) fn compact(&self) {
        let queued = {
            let mut s = self.session.lock().unwrap_or_else(|e| e.into_inner());
            if s.has_compaction_pending() {
                return;
            }
            s.enqueue(Ask::Compaction, None, true).is_ok()
        };
        if queued {
            self.kick();
        }
    }

    /// Withdraws the newest queued user prompt that has not started running yet.
    pub(crate) async fn withdraw(&self) -> Option<crate::doc::InboxEntry> {
        let (popped, active) = {
            let mut s = self.session.lock().unwrap_or_else(|e| e.into_inner());
            (s.withdraw_last_inbox(), s.active_item())
        };
        let inbox = self.history.inbox().await;
        let entry = match popped {
            Some(id) => inbox.into_iter().find(|entry| entry.id == id),
            None => inbox
                .into_iter()
                .rev()
                .find(|entry| !entry.notification && Some(entry.id) != active),
        }?;
        let _ = self.history.inbox_remove(&entry.id.to_string()).await;
        self.history.persisted().await;
        let _ = self.changes.send(self.id.clone());
        Some(entry)
    }

    pub async fn status(&self) -> Status {
        self.history.state().await.unwrap_or_else(|| {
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

    pub async fn spent(&self) -> Result<Spent, StoreError> {
        let live = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .writing_usage();
        let mut spent = self.history.spent().await;
        if let Some(live) = live {
            spent.add(live);
        }
        Ok(spent)
    }

    pub async fn last_active(&self) -> Result<Option<DateTime<Utc>>, StoreError> {
        Ok(self.history.last_created_at().await)
    }

    pub async fn watch(&self) -> Result<broadcast::Receiver<AgentRuntimeEvent>, StoreError> {
        Ok(self.events.subscribe())
    }

    /// Lets this instance go: the turn in flight is stopped, the fold this
    /// instance registered is dropped, and what the document owes the disk is
    /// written. The document itself stays open — a hot swap's successor reads
    /// the same conversation, and closing it here would take that away from it.
    /// A deleted agent closes its own, after this.
    pub(super) async fn stop(&self, detach: bool) {
        if !detach {
            let maybe_run = self
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .run_id();
            if let Some(run_id) = maybe_run {
                crate::cancel::cancel(&run_id);
            }
        }
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .close();
        crate::onion::drop_fold(&self.id);
        self.history.persisted().await;
    }

    /// Repairs and resumes the turn a previous instance left busy under this
    /// runtime: the module was swapped or unmounted while the turn ran, and
    /// this instance still owns the document, so it does what a boot does for a
    /// turn a dead daemon left writing — under the same breaker, since a module
    /// that cuts its turn again would only be swapped for another that does. The
    /// inbox is not touched: its taken marks belong to turns this instance still
    /// has queued.
    pub(crate) async fn resume_detached(&self) {
        let decision =
            BootMode::over(&self.history, self.history.state().await.as_ref(), &self.id).await;
        // The repair writes through the history alone. It runs on a session of
        // its own, as a boot's does, so the live session's lock is never held
        // across an await.
        let mut repair = session::Session::new(
            self.history.clone(),
            self.status.clone(),
            Arc::new(Mutex::new(None)),
        );
        // The words that started this turn set the boot-recovery cancel when
        // they were taken in. They are the turn being resumed, not a newer one
        // to resume over, so clear the stale mark; a person who speaks or stops
        // while the repaired turn waits sets it again.
        self.cancel_recovery
            .store(false, std::sync::atomic::Ordering::Release);
        let recovery = match repair.recover_on_boot(decision.clone()).await {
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

    /// The row as a listing reads it, without opening anything the document
    /// does not already say.
    pub async fn view(&self) -> Result<AgentView, StoreError> {
        let meta = self.record().await?;
        let seen_at = self
            .last_active()
            .await?
            .unwrap_or_else(|| meta.created_at.with_timezone(&Utc));
        Ok(AgentView {
            status: self.status().await,
            seen_at,
            spent: self.spent().await?,
            context: self.context(),
            is_open: true,
            meta,
        })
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

/// What the one who owns the document does once a run it found busy is
/// repaired — a boot over a turn a dead daemon left writing, this instance
/// over a turn a previous instance left detached. The breaker's reason goes in
/// the document when the breaker settled the turn; rest is written when there
/// proved nothing to resume; otherwise the repaired turn is put on disk first
/// and scheduled through [`resume`].
async fn finish_recovery(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    history: &History,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    cancel_recovery: &Arc<std::sync::atomic::AtomicBool>,
    decision: &BootMode,
    recovery: RecoveryAction,
) {
    if let BootMode::Settle {
        reason: Some(message),
    } = decision
    {
        // The settle wrote the record's stop; the document says a run is not
        // going on, and the reason is the record's to carry.
        let _ = history.set_state(&Status::Failed(message.clone())).await;
        history.persisted().await;
    }
    match recovery {
        RecoveryAction::None => {
            // A boot that read a busy run as its own and found nothing to
            // resume would otherwise leave the document saying a run is going
            // that nobody is doing: a screen waits for a reply that will never
            // come, and every restart counts against the breaker for a turn
            // there was never anything to resume.
            if matches!(decision, BootMode::Recover { .. }) {
                let _ = history.set_state(&Status::Idle).await;
                let _ = history.reset_recovery_attempts().await;
                history.persisted().await;
            }
        }
        recovery => {
            // What the boot repaired is on disk before the turn is resumed: a
            // resume that dies the way the last one did must not find the
            // history back where it started.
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

#[derive(Clone)]
pub(crate) struct Configure {
    id: String,
    store: Store,
    home: std::path::PathBuf,
    settings: Arc<Settings>,
    agents: Weak<crate::agents::Agents>,
    /// The host this conversation's fold writes through: what the driver
    /// settles a run on, without a global table lookup.
    host: Arc<RuntimeHost>,
}

impl Configure {
    pub(crate) fn host(&self) -> &Arc<RuntimeHost> {
        &self.host
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// Whether the conversation can run a turn at all: the model it names
    /// exists in the workspace's config. What a turn actually runs with is
    /// `config_data`'s answer, resolved when the loop asks.
    async fn config(&self) -> Result<(), StoreError> {
        crate::lifecycle::ensure_providers().await;
        let row = crate::store::record_at(&self.store, &self.home).await?;
        let model_name = row.model.ok_or_else(|| StoreError::NoModel {
            id: self.id.clone(),
        })?;
        self.settings
            .providers()
            .resolve(&model_name)
            .ok_or_else(|| StoreError::UnknownModel { model: model_name })?;
        Ok(())
    }

    /// What a turn in this conversation runs with, as the turn loop reads it:
    /// the model and the endpoint it streams from, the tools it may call, the
    /// compaction it folds by. The tool catalog is resolved here (the onion's
    /// rings both seen); the images a request carries resolve here too.
    pub(crate) async fn config_data(&self) -> Result<AgentConfigData, StoreError> {
        crate::lifecycle::ensure_providers().await;
        let row = crate::store::record_at(&self.store, &self.home).await?;
        let subagent = row.subagent;
        let model_name = row.model.clone().ok_or_else(|| StoreError::NoModel {
            id: self.id.clone(),
        })?;
        let resolved = self
            .settings
            .providers()
            .resolve(&model_name)
            .ok_or_else(|| StoreError::UnknownModel {
                model: model_name.clone(),
            })?;
        // The catalog over the bus: this crate writes its own half, the machine
        // module's listener appends its tools on the same chain, and an
        // interceptor between them sees one catalog rather than two halves
        // passed out of band.
        let catalog =
            crate::onion::extend_catalog(&crate::ride::std_workspace::ext::ToolCatalogRequest {
                agent_id: self.id.clone(),
                vision: resolved.sees_images,
                subagent,
            })
            .await;
        Ok(AgentConfigData {
            provider: resolved.endpoint.clone(),
            model: ModelConfig {
                effort: row.effort.as_deref().and_then(|name| resolved.effort(name)),
                ..resolved.config()
            },
            tool_specs: catalog,
            compaction: crate::engine::CompactionConfig {
                instructions: compaction::COMPACTION.to_string(),
                context_window: resolved.context_length,
                // Only ask for an effort this model accepts; never guess.
                effort: resolved
                    .efforts
                    .contains(&Effort::Low)
                    .then_some(Effort::Low),
            },
            places_images: !resolved.sees_images,
            subagent,
        })
    }

    fn image_placer(&self) -> PlaceImage {
        let media = self.host.media.clone();
        let agent_id = self.id.clone();
        Arc::new(move |url: String| {
            let media = media.clone();
            let agent_id = agent_id.clone();
            Box::pin(async move { media.place(&agent_id, &url).await })
        })
    }

    pub(crate) fn image_resolver(&self) -> ResolveImage {
        let media = self.host.media.clone();
        let agent_id = self.id.clone();
        Arc::new(move |url: String| {
            let media = media.clone();
            let agent_id = agent_id.clone();
            Box::pin(async move { media.resolve(&agent_id, &url).await })
        })
    }

    pub(crate) fn image_placer_if_blind(&self, places_images: bool) -> Option<PlaceImage> {
        places_images.then(|| self.image_placer())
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

/// Schedules the turn a boot repaired: after a grace period in which a person
/// can still stop it, the conversation is driven on from the history the boot
/// left.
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
        crate::network::sleep(std::time::Duration::from_millis(recovery_delay_ms())).await;
        // An instance that began retiring during the grace period leaves the
        // turn to its successor, the document still saying it is going on.
        if cancel.load(std::sync::atomic::Ordering::Acquire)
            || matches!(history.state().await, Some(Status::Interrupted))
            || crate::lifecycle::is_retiring()
        {
            return;
        }
        if let Err(err) = configure.config().await {
            let _ = history.set_state(&Status::Failed(err.to_string())).await;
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
        drive::spawn_drive(session.clone(), configure.clone(), events.clone());
    }));
}
