//! Transitional adapter crate isolating `ride:std-client` WIT bindings,
//! typed session/view APIs, and `ride-std::persist::*` flush hooks from
//! `ride-client`.

pub mod bindings;
mod error;

pub mod view {
    pub use super::bindings::exports::ride::std_client::view::*;

    impl AgentView {
        pub fn is_busy(&self) -> bool {
            matches!(self.state, AgentState::Answering | AgentState::Compacting)
        }

        pub fn state_label(&self) -> &str {
            &self.state_label
        }

        pub fn time_label(&self) -> &str {
            &self.time_label
        }

        pub fn status_label(&self) -> &str {
            &self.status_label
        }

        pub fn usage_parts(&self) -> &[String] {
            &self.usage_parts
        }

        pub fn context_label(&self) -> Option<&str> {
            self.context_label.as_deref()
        }

        pub fn interrupted(&self) -> bool {
            matches!(self.state, AgentState::Interrupted)
        }

        pub fn failed(&self) -> Option<&str> {
            match &self.state {
                AgentState::Failed(message) => Some(message),
                _ => None,
            }
        }
    }

    impl MessageDraft {
        pub fn draft_text(&self) -> String {
            self.display_text.clone()
        }
    }
}

pub use self::bindings::{ClientError, ConversationMove, ConversationSnapshot, ExternalError};
pub use ride_client::{BundleSyncState, ConnectionState, SyncedClientModule, SyncedUiModule};

use futures::stream::{BoxStream, StreamExt};
use ride_kernel::Bus;
use ride_kernel::bundle::{BundleReport, BundleView};
use ride_kernel::host::{Daemon, RidePaths};
use ride_kernel::wasm::wasm_executor;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{mpsc, watch};

pub type Client = StdClient;
pub type DaemonClient = StdClient;

/// Transitional UI sync state carrying `has_engine` for Phase-2 `ride-tauri`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum CompatBundleSyncState {
    Connecting,
    FetchingManifest,
    Downloading {
        completed: usize,
        total: usize,
        current: String,
        bytes_done: u64,
        bytes_total: u64,
    },
    Mounting {
        completed: usize,
        total: usize,
        current: String,
    },
    Ready {
        has_engine: bool,
        module_count: usize,
        #[serde(default)]
        ui_module_count: usize,
    },
    Error {
        message: String,
    },
}

pub fn compat_sync_state(state: &BundleSyncState, has_engine: bool) -> CompatBundleSyncState {
    match state {
        BundleSyncState::Connecting => CompatBundleSyncState::Connecting,
        BundleSyncState::FetchingManifest => CompatBundleSyncState::FetchingManifest,
        BundleSyncState::Downloading {
            completed,
            total,
            current,
            bytes_done,
            bytes_total,
        } => CompatBundleSyncState::Downloading {
            completed: *completed,
            total: *total,
            current: current.clone(),
            bytes_done: *bytes_done,
            bytes_total: *bytes_total,
        },
        BundleSyncState::Mounting {
            completed,
            total,
            current,
        } => CompatBundleSyncState::Mounting {
            completed: *completed,
            total: *total,
            current: current.clone(),
        },
        BundleSyncState::Ready {
            module_count,
            ui_module_count,
            ..
        } => CompatBundleSyncState::Ready {
            has_engine,
            module_count: *module_count,
            ui_module_count: *ui_module_count,
        },
        BundleSyncState::Error { message } => CompatBundleSyncState::Error {
            message: message.clone(),
        },
    }
}

fn block_on_here<F: std::future::Future>(future: F) -> F::Output {
    futures::executor::block_on(tokio::task::coop::unconstrained(future))
}

fn stage_local_media(media: &[PathBuf]) -> Result<Vec<String>, ClientError> {
    use base64::Engine;
    media
        .iter()
        .map(|p| {
            let s = p.to_string_lossy();
            if s.starts_with("asset:")
                || s.starts_with("http://")
                || s.starts_with("https://")
                || s.starts_with("data:")
            {
                return Ok(s.into_owned());
            }
            let bytes = std::fs::read(p)
                .map_err(|err| ClientError::InvalidRequest(format!("{}: {err}", p.display())))?;
            Ok(format!(
                "data:application/octet-stream;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            ))
        })
        .collect()
}

struct AbortGuard(tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct WatchSinks {
    agents_tx: watch::Sender<Option<Vec<view::AgentView>>>,
    models_tx: watch::Sender<Option<Vec<view::ModelView>>>,
    commands_tx: watch::Sender<Vec<view::SlashCommand>>,
    errors_tx: watch::Sender<Option<ClientError>>,
    conversation_tx: watch::Sender<Option<ConversationSnapshot>>,
    moves_tx: mpsc::UnboundedSender<ConversationMove>,
}

fn tell(
    moves: &mpsc::UnboundedSender<ConversationMove>,
    conversation: &watch::Sender<Option<ConversationSnapshot>>,
    step: view::ConversationStep,
) {
    let _ = moves.send(step.moved);
    let _ = conversation.send(step.snapshot);
}

fn spawn_watch_loop(watch_bus: Bus, sinks: WatchSinks) -> AbortGuard {
    let WatchSinks {
        agents_tx,
        models_tx,
        commands_tx,
        errors_tx,
        conversation_tx: watch_conversation,
        moves_tx: watch_moves,
    } = sinks;
    let abort = wasm_executor()
        .spawn(async move {
            let Ok(mut stream) = bindings::watch(&watch_bus).await else {
                return;
            };
            while let Some(item) = stream.next().await {
                let event = match item {
                    Ok(event) => event,
                    Err(err) => {
                        let _ = errors_tx.send(Some(err));
                        break;
                    }
                };
                match event {
                    view::WatchEvent::Agents(list) => {
                        let _ = agents_tx.send(Some(list));
                    }
                    view::WatchEvent::Models(list) => {
                        let _ = models_tx.send(Some(list));
                    }
                    view::WatchEvent::Errors(err) => {
                        let _ = errors_tx.send(err);
                    }
                    view::WatchEvent::Commands(list) => {
                        let _ = commands_tx.send(list);
                    }
                    view::WatchEvent::Conversation(step) => {
                        tell(&watch_moves, &watch_conversation, step);
                    }
                }
            }
        })
        .abort_handle();
    AbortGuard(abort)
}

struct StdClientInner {
    client: ride_client::Client,
    resolved_url: Option<String>,
    engine_ready: watch::Sender<bool>,
    mounted_std_sha: Mutex<Option<String>>,
    engine_sync_lock: tokio::sync::Mutex<()>,
    agents: watch::Receiver<Option<Vec<view::AgentView>>>,
    models: watch::Receiver<Option<Vec<view::ModelView>>>,
    commands: watch::Receiver<Vec<view::SlashCommand>>,
    errors: watch::Receiver<Option<ClientError>>,
    conversation: watch::Receiver<Option<ConversationSnapshot>>,
    agents_tx: watch::Sender<Option<Vec<view::AgentView>>>,
    models_tx: watch::Sender<Option<Vec<view::ModelView>>>,
    commands_tx: watch::Sender<Vec<view::SlashCommand>>,
    errors_tx: watch::Sender<Option<ClientError>>,
    conversation_tx: watch::Sender<Option<ConversationSnapshot>>,
    moves_tx: mpsc::UnboundedSender<ConversationMove>,
    selection: watch::Sender<Option<Option<String>>>,
    moves: Mutex<Option<mpsc::UnboundedReceiver<ConversationMove>>>,
    watch_abort: Mutex<Option<AbortGuard>>,
    _sync_watch_abort: Option<AbortGuard>,
    _selection_abort: AbortGuard,
}

#[derive(Clone)]
pub struct StdClient {
    inner: Arc<StdClientInner>,
}

impl Deref for StdClient {
    type Target = ride_client::Client;

    fn deref(&self) -> &Self::Target {
        &self.inner.client
    }
}

impl StdClient {
    fn wrap(client: ride_client::Client) -> Self {
        let (resolved_url, ready) = if client.is_override_mode() {
            match block_on_here(bindings::init(client.bus(), client.url().to_string())) {
                Ok(resolved) => (Some(resolved), true),
                Err(_) => (None, false),
            }
        } else {
            (None, false)
        };
        let (engine_ready, _) = watch::channel(ready);
        let (agents_tx, agents) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (commands_tx, commands) = watch::channel(Vec::new());
        let (errors_tx, errors) = watch::channel(None);
        let (conversation_tx, conversation) = watch::channel(None);
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let (selection_tx, mut selection_rx) = watch::channel(None);
        let watch_abort = ready.then(|| {
            spawn_watch_loop(
                client.bus().clone(),
                WatchSinks {
                    agents_tx: agents_tx.clone(),
                    models_tx: models_tx.clone(),
                    commands_tx: commands_tx.clone(),
                    errors_tx: errors_tx.clone(),
                    conversation_tx: conversation_tx.clone(),
                    moves_tx: moves_tx.clone(),
                },
            )
        });
        let inner = Arc::new_cyclic(|weak: &std::sync::Weak<StdClientInner>| {
            let sel_weak = weak.clone();
            let selection_abort = AbortGuard(
                wasm_executor()
                    .spawn(async move {
                        while selection_rx.changed().await.is_ok() {
                            let Some(target) = selection_rx.borrow_and_update().clone() else {
                                continue;
                            };
                            let Some(inner) = sel_weak.upgrade() else {
                                return;
                            };
                            let bus = inner.client.bus().clone();
                            let _ = match target {
                                Some(id) => bindings::select(&bus, id).await,
                                None => bindings::unselect(&bus).await,
                            };
                        }
                    })
                    .abort_handle(),
            );
            let sync_watch_abort = (!client.is_override_mode()).then(|| {
                let mut rx = client.client_modules();
                let sync_weak = weak.clone();
                AbortGuard(
                    wasm_executor()
                        .spawn(async move {
                            while rx.changed().await.is_ok() {
                                let _ = rx.borrow_and_update();
                                let Some(inner) = sync_weak.upgrade() else {
                                    break;
                                };
                                let wrapper = Self { inner };
                                let _ = wrapper.ensure_engine_synced().await;
                            }
                        })
                        .abort_handle(),
                )
            });
            StdClientInner {
                client,
                resolved_url,
                engine_ready,
                mounted_std_sha: Mutex::new(None),
                engine_sync_lock: tokio::sync::Mutex::new(()),
                agents,
                models,
                commands,
                errors,
                conversation,
                agents_tx,
                models_tx,
                commands_tx,
                errors_tx,
                conversation_tx,
                moves_tx,
                selection: selection_tx,
                moves: Mutex::new(Some(moves_rx)),
                watch_abort: Mutex::new(watch_abort),
                _sync_watch_abort: sync_watch_abort,
                _selection_abort: selection_abort,
            }
        });
        Self { inner }
    }

    pub fn connect(url: Option<String>) -> Self {
        Self::wrap(ride_client::Client::connect(url))
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self::wrap(ride_client::Client::new(base_url))
    }

    pub fn with_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::wrap(ride_client::Client::with_files(paths, base_url))
    }

    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::wrap(ride_client::Client::with_token(base_url, token))
    }

    pub fn url(&self) -> &str {
        self.inner
            .resolved_url
            .as_deref()
            .unwrap_or_else(|| self.inner.client.url())
    }

    pub fn engine_ready(&self) -> bool {
        *self.inner.engine_ready.borrow()
    }

    pub fn engine_ready_stream(&self) -> watch::Receiver<bool> {
        self.inner.engine_ready.subscribe()
    }

    pub fn compat_sync_state(&self) -> CompatBundleSyncState {
        let sync = self.inner.client.sync_state().borrow().clone();
        compat_sync_state(&sync, self.engine_ready())
    }

    async fn ensure_engine_synced(&self) -> Result<bool, ClientError> {
        if self.inner.client.is_override_mode() {
            return Ok(self.engine_ready());
        }
        let _guard = self.inner.engine_sync_lock.lock().await;
        let std_client = self
            .inner
            .client
            .current_client_modules()
            .into_iter()
            .find(|m| m.module == "ride-std-client");
        let Some(entry) = std_client else {
            *self
                .inner
                .watch_abort
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *self
                .inner
                .mounted_std_sha
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            let _ = self.inner.engine_ready.send_replace(false);
            return Ok(false);
        };
        let already_ready = {
            let sha = self
                .inner
                .mounted_std_sha
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            sha.as_deref() == Some(entry.sha256.as_str()) && self.engine_ready()
        };
        if already_ready {
            return Ok(true);
        }
        if let Err(err) = bindings::init(self.bus(), self.url().to_string()).await {
            let _ = self.inner.engine_ready.send_replace(false);
            return Err(err);
        }
        {
            let mut sha_guard = self
                .inner
                .mounted_std_sha
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let changed = sha_guard.as_deref() != Some(entry.sha256.as_str());
            *sha_guard = Some(entry.sha256);
            let mut watch_guard = self
                .inner
                .watch_abort
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if changed || watch_guard.is_none() {
                *watch_guard = Some(spawn_watch_loop(
                    self.bus().clone(),
                    WatchSinks {
                        agents_tx: self.inner.agents_tx.clone(),
                        models_tx: self.inner.models_tx.clone(),
                        commands_tx: self.inner.commands_tx.clone(),
                        errors_tx: self.inner.errors_tx.clone(),
                        conversation_tx: self.inner.conversation_tx.clone(),
                        moves_tx: self.inner.moves_tx.clone(),
                    },
                ));
            }
        }
        self.inner.client.reconnect();
        let _ = self.inner.engine_ready.send_replace(true);
        Ok(true)
    }

    pub async fn sync_bundles(&self) -> Result<bool, ClientError> {
        if self.inner.client.is_override_mode() {
            return Ok(self.engine_ready());
        }
        self.inner
            .client
            .sync_bundles()
            .await
            .map_err(ClientError::from)?;
        self.ensure_engine_synced().await
    }

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<view::AgentView>>> {
        self.inner.agents.clone()
    }

    pub fn models(&self) -> watch::Receiver<Option<Vec<view::ModelView>>> {
        self.inner.models.clone()
    }

    pub fn commands(&self) -> watch::Receiver<Vec<view::SlashCommand>> {
        self.inner.commands.clone()
    }

    pub fn errors(&self) -> watch::Receiver<Option<ClientError>> {
        self.inner.errors.clone()
    }

    pub fn conversation(&self) -> watch::Receiver<Option<ConversationSnapshot>> {
        self.inner.conversation.clone()
    }

    pub fn take_moves(&self) -> Option<mpsc::UnboundedReceiver<ConversationMove>> {
        self.inner
            .moves
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub async fn flush(&self) {
        self.inner.client.flush().await;
        let _ = self
            .bus()
            .deliver(
                "ride-std::persist::client",
                "local",
                "\"Flush\"".to_string(),
            )
            .await;
        if let Some(orch) = Daemon::embedded_orchestrator() {
            let _ = orch
                .bus()
                .deliver(
                    "ride-std::persist::server",
                    "local",
                    "\"Flush\"".to_string(),
                )
                .await;
        }
    }

    pub fn select(&self, id: &str) {
        let _ = block_on_here(bindings::select(self.bus(), id.to_string()));
    }

    pub fn unselect(&self) {
        let _ = block_on_here(bindings::unselect(self.bus()));
    }

    pub fn spawn_select(&self, id: &str) {
        self.inner
            .selection
            .send_replace(Some(Some(id.to_string())));
    }

    pub fn spawn_unselect(&self) {
        self.inner.selection.send_replace(Some(None));
    }

    pub fn prompt_at(&self, agent_id: &str, index: usize) -> Option<view::PromptView> {
        block_on_here(bindings::prompt_at(
            self.bus(),
            agent_id.to_string(),
            index as u64,
        ))
        .ok()
        .flatten()
    }

    pub fn watch_row(&self, agent_id: &str, index: usize) -> BoxStream<'static, ()> {
        let bus = self.bus().clone();
        let id = agent_id.to_string();
        Box::pin(async_stream::stream! {
            let Ok(mut stream) = bindings::watch_row(&bus, id, index as u64).await else { return };
            while let Some(()) = stream.next().await {
                yield ();
            }
        })
    }

    pub async fn start_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        text: &str,
        media: &[PathBuf],
    ) -> Result<view::AgentView, ClientError> {
        let draft = view::MessageDraft {
            text: text.to_string(),
            media: stage_local_media(media)?,
            display_text: text.to_string(),
        };
        bindings::start_agent(
            self.bus(),
            view::StartAgentRequest {
                name: name.to_string(),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
                draft,
            },
        )
        .await
    }

    pub async fn create_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<view::AgentView, ClientError> {
        bindings::create_agent(
            self.bus(),
            view::CreateAgentRequest {
                name: name.to_string(),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
            },
        )
        .await
    }

    pub async fn get_agent(&self, id: &str) -> Result<view::AgentView, ClientError> {
        bindings::get_agent(self.bus(), id.to_string()).await
    }

    pub async fn delete_agent(&self, id: &str) -> Result<Vec<String>, ClientError> {
        bindings::delete_agent(self.bus(), id.to_string()).await
    }

    pub async fn ext_http(
        &self,
        module: &str,
        method: &str,
        path: &str,
        query: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<view::ExtHttpReply, ClientError> {
        bindings::ext_http(
            self.bus(),
            view::ExtHttpCall {
                module: module.to_string(),
                method: method.to_string(),
                path: path.to_string(),
                query,
                body,
            },
        )
        .await
    }

    pub async fn agent_self(&self, id: &str) -> Result<String, ClientError> {
        let reply = self
            .ext_http(
                "persona",
                "GET",
                &format!("/agents/{id}/self"),
                Vec::new(),
                Vec::new(),
            )
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(ClientError::Api(view::ApiError {
                status: reply.status,
                message: String::from_utf8_lossy(&reply.body).into_owned(),
            }));
        }
        String::from_utf8(reply.body).map_err(|err| {
            ClientError::Other(view::ExternalError {
                code: "internal".into(),
                message: err.to_string(),
                status: None,
                detail: None,
            })
        })
    }

    pub async fn send_chat(
        &self,
        agent_id: &str,
        text: &str,
        media: &[PathBuf],
    ) -> Result<(), ClientError> {
        let draft = view::MessageDraft {
            text: text.to_string(),
            media: stage_local_media(media)?,
            display_text: text.to_string(),
        };
        let snapshot = bindings::send_chat(self.bus(), agent_id.to_string(), draft).await?;
        self.landed(snapshot);
        Ok(())
    }

    fn landed(&self, snapshot: Option<ConversationSnapshot>) {
        tell(
            &self.inner.moves_tx,
            &self.inner.conversation_tx,
            view::ConversationStep {
                snapshot,
                moved: ConversationMove::Live,
            },
        );
    }

    pub async fn run_slash(&self, agent_id: &str, line: &str) -> Result<(), ClientError> {
        bindings::run_slash(self.bus(), agent_id.to_string(), line.to_string()).await
    }

    pub async fn interrupt(&self, agent_id: &str) -> Result<(), ClientError> {
        bindings::interrupt(self.bus(), agent_id.to_string()).await
    }

    pub async fn compact(&self, agent_id: &str) -> Result<(), ClientError> {
        bindings::compact(self.bus(), agent_id.to_string()).await
    }

    pub async fn withdraw(
        &self,
        agent_id: &str,
    ) -> Result<Option<view::MessageDraft>, ClientError> {
        bindings::withdraw(self.bus(), agent_id.to_string()).await
    }

    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), ClientError> {
        bindings::set_model(
            self.bus(),
            view::ModelAssignment {
                agent_id: agent_id.to_string(),
                model: model.to_string(),
            },
        )
        .await
    }

    pub async fn set_effort(
        &self,
        agent_id: &str,
        effort: Option<&str>,
    ) -> Result<(), ClientError> {
        bindings::set_effort(
            self.bus(),
            view::EffortAssignment {
                agent_id: agent_id.to_string(),
                effort: effort.map(str::to_string),
            },
        )
        .await
    }

    pub async fn get_config(&self) -> Result<String, ClientError> {
        bindings::get_config(self.bus()).await
    }

    pub async fn save_config(&self, patch_json: &str) -> Result<Vec<view::ModelView>, ClientError> {
        bindings::save_config(self.bus(), patch_json.to_string()).await
    }

    pub async fn export_settings(&self) -> Result<String, ClientError> {
        bindings::export_settings(self.bus()).await
    }

    pub async fn import_settings(
        &self,
        raw_json: &str,
    ) -> Result<Vec<view::ModelView>, ClientError> {
        bindings::import_settings(self.bus(), raw_json.to_string()).await
    }

    pub async fn reload_config(&self) -> Result<view::ReloadOutcome, ClientError> {
        bindings::reload_config(self.bus()).await
    }

    pub async fn export_agent(&self, id: &str) -> Result<Vec<u8>, ClientError> {
        bindings::export_bundle(self.bus(), id.to_string()).await
    }

    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, ClientError> {
        Ok(
            serde_json::to_string(&bindings::import_bundle(self.bus(), bytes).await?)
                .unwrap_or_default(),
        )
    }

    pub async fn version(&self) -> Result<Value, ClientError> {
        self.inner.client.version().await.map_err(ClientError::from)
    }

    pub async fn bundles(&self) -> Result<Vec<BundleView>, ClientError> {
        self.inner.client.bundles().await.map_err(ClientError::from)
    }

    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .inner
            .client
            .bundles_install(zip, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.client.is_override_mode() && report.enabled {
            let _ = self.ensure_engine_synced().await;
        }
        Ok(report)
    }

    pub async fn bundles_install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .inner
            .client
            .bundles_install_url(spec, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.client.is_override_mode() && report.enabled {
            let _ = self.ensure_engine_synced().await;
        }
        Ok(report)
    }

    pub async fn bundles_upgrade(
        &self,
        name: &str,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .inner
            .client
            .bundles_upgrade(name, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.client.is_override_mode() && report.enabled {
            let _ = self.ensure_engine_synced().await;
        }
        Ok(report)
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .inner
            .client
            .bundles_set_enabled(name, enabled, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.client.is_override_mode() {
            let _ = self.ensure_engine_synced().await;
        }
        Ok(report)
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, ClientError> {
        let value = self
            .inner
            .client
            .bundles_remove(name, purge)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.client.is_override_mode() {
            let _ = self.ensure_engine_synced().await;
        }
        Ok(value)
    }

    pub fn media_ok(&self, path: &str) -> bool {
        block_on_here(bindings::media_ok(self.bus(), path.to_string())).unwrap_or(false)
    }

    pub fn media_size(&self, scope: &str, path: &str) -> Option<(u32, u32)> {
        block_on_here(bindings::media_size(
            self.bus(),
            scope.to_string(),
            path.to_string(),
        ))
        .ok()
        .flatten()
    }

    pub async fn media_path(&self, scope: &str, path: &str) -> Result<PathBuf, ClientError> {
        let resolved =
            bindings::media_path(self.bus(), scope.to_string(), path.to_string()).await?;
        let path = PathBuf::from(resolved);
        let sandbox = self
            .inner
            .client
            .module_sandbox_for("ride-std", "ride-std-client");
        Ok(match path.strip_prefix("/bundle") {
            Ok(rel) if rel.as_os_str().is_empty() => sandbox,
            Ok(rel) => sandbox.join(rel),
            Err(_) => path,
        })
    }

    pub async fn upload_media_bytes(
        &self,
        scope: &str,
        bytes: Vec<u8>,
    ) -> Result<String, ClientError> {
        bindings::upload_media_bytes(
            self.bus(),
            view::MediaUploadBytes {
                scope: scope.to_string(),
                media_type: String::new(),
            },
            bytes,
        )
        .await
    }

    fn default_meta() -> &'static view::ClientMeta {
        static META: OnceLock<view::ClientMeta> = OnceLock::new();
        META.get_or_init(|| view::ClientMeta {
            efforts: Vec::new(),
            api_types: Vec::new(),
            default_api_type: String::new(),
        })
    }

    pub fn meta(&self) -> view::ClientMeta {
        block_on_here(bindings::meta(self.bus())).unwrap_or_else(|_| Self::default_meta().clone())
    }

    pub fn config_issues(&self, raw: &str) -> Result<String, ClientError> {
        Ok(
            serde_json::to_string(&block_on_here(bindings::config_issues(
                self.bus(),
                raw.to_string(),
            ))?)
            .unwrap_or_default(),
        )
    }

    pub fn resolve_slash(
        &self,
        line: &str,
        selected: usize,
    ) -> Option<(String, view::SlashAnswer)> {
        let answer = block_on_here(bindings::resolve_slash(
            self.bus(),
            line.to_string(),
            selected as u32,
        ))
        .ok()
        .flatten()?;
        let kind = match answer.action {
            view::CommandAction::Help => "help",
            view::CommandAction::Reload => "reload",
            view::CommandAction::Exit => "exit",
            view::CommandAction::Bundles => "bundle",
            view::CommandAction::NewAgent => "new",
            view::CommandAction::Models => "models",
            view::CommandAction::Agent => "daemon",
        };
        let raw =
            json!({ "name": answer.name, "args": answer.args, "line": answer.line, "kind": kind })
                .to_string();
        Some((raw, answer))
    }

    pub async fn probe(url: &str, token: Option<&str>) -> Result<(), ClientError> {
        ride_client::Client::probe(url, token)
            .await
            .map_err(ClientError::from)
    }

    pub async fn login(url: &str, secret: &str) -> Result<String, ClientError> {
        ride_client::Client::login(url, secret)
            .await
            .map_err(ClientError::from)
    }

    pub fn token_new(home: &Path) -> Result<(), ClientError> {
        ride_client::Client::token_new(home).map_err(ClientError::from)
    }

    pub fn token_issue(home: &Path, ttl: u64) -> Result<String, ClientError> {
        ride_client::Client::token_issue(home, ttl).map_err(ClientError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_pulls_and_mounts_release_bundle_from_daemon() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let release_dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/wasm32-wasip2/release");
        if !release_dir.join("bundle.json").is_file()
            || !release_dir.join("ride_std_client.wasm").is_file()
        {
            return;
        }
        let stamp = format!(
            "{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"pull-release")
        );
        let daemon_home = std::env::temp_dir().join(format!("ride-daemon-pull-{stamp}"));
        let client_home = std::env::temp_dir().join(format!("ride-client-pull-{stamp}"));
        let _ = std::fs::remove_dir_all(&daemon_home);
        let _ = std::fs::remove_dir_all(&client_home);
        std::fs::create_dir_all(&daemon_home).expect("daemon home");
        std::fs::create_dir_all(&client_home).expect("client home");
        let daemon_paths = RidePaths::new(&daemon_home);
        let client_paths = RidePaths::new(&client_home);
        ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, &release_dir)
            .expect("seed daemon bundle");

        let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("daemon starts");
        std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

        let client = Client::with_files(client_paths, format!("http://127.0.0.1:{}", hosted.port));
        let ready = client.sync_bundles().await.expect("pull sync succeeds");
        assert!(ready, "thin client must mark engine ready after pull sync");
        assert!(client.engine_ready());
        let meta = client.meta();
        assert!(!meta.default_api_type.is_empty());
        assert!(!meta.efforts.is_empty());

        if release_dir.join("ui/persona/entry.js").is_file() {
            let ui_mods = client.current_ui_modules();
            let persona = ui_mods
                .iter()
                .find(|m| m.module == "ride-std-persona")
                .expect("ride-std-persona UI module synced from ride-std bundle");
            let cache_dir = persona
                .cache_dir
                .as_ref()
                .expect("persona UI unpacked to client cache");
            assert!(cache_dir.join("entry.js").is_file());
        }

        client.flush().await;
        client.reconnect();

        drop(client);
        drop(hosted);
        let _ = std::fs::remove_dir_all(&daemon_home);
        let _ = std::fs::remove_dir_all(&client_home);
    }
}
