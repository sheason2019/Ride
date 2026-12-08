//! Shared native host handle on the engine (`ride:std-client` bound in
//! [`bindings`]) for both `ride-ratatui` and `ride-tauri`.

pub mod bindings;
mod error;
mod sync;
pub use sync::{BundleSyncState, SyncedUiModule};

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

use futures::stream::{BoxStream, StreamExt};
use ride_kernel::auth::ClientCredential;
use ride_kernel::bundle::channel::BundleChannel;
use ride_kernel::bundle::{BundleReport, BundleView};
use ride_kernel::host::{
    DEFAULT_PORT, Daemon, RidePaths, boot_client_orchestrator, boot_thin_client_orchestrator,
    local_url,
};
use ride_kernel::wasm::wasm_executor;
use ride_kernel::{Bus, Orchestrator};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{mpsc, watch};

pub type DaemonClient = Client;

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

enum BootMode {
    Files { url: String, paths: RidePaths },
    Token { url: String, token: Arc<str> },
}

impl BootMode {
    fn parts(&self) -> (RidePaths, String, ClientCredential, bool, &str) {
        match self {
            Self::Files { url, paths } => (
                paths.clone(),
                url.clone(),
                ClientCredential::key(paths).expect("this home's signing key opens"),
                true,
                url,
            ),
            Self::Token { url, token } => (
                RidePaths::default(),
                url.clone(),
                ClientCredential::Token(Arc::clone(token)),
                false,
                url,
            ),
        }
    }
}

pub(crate) struct ClientInner {
    pub(crate) url: String,
    pub(crate) paths: RidePaths,
    pub(crate) credential: ClientCredential,
    pub(crate) override_mode: bool,
    pub(crate) orchestrator: Orchestrator,
    pub(crate) bus: Bus,
    pub(crate) sandbox_dir: PathBuf,
    pub(crate) engine_ready: watch::Sender<bool>,
    pub(crate) sync_state: watch::Sender<BundleSyncState>,
    pub(crate) ui_modules: watch::Receiver<Vec<SyncedUiModule>>,
    pub(crate) ui_modules_tx: watch::Sender<Vec<SyncedUiModule>>,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) mounted_hashes: Arc<Mutex<HashMap<String, String>>>,
    pub(crate) agents: watch::Receiver<Option<Vec<view::AgentView>>>,
    pub(crate) models: watch::Receiver<Option<Vec<view::ModelView>>>,
    pub(crate) commands: watch::Receiver<Vec<view::SlashCommand>>,
    pub(crate) errors: watch::Receiver<Option<ClientError>>,
    pub(crate) conversation: watch::Receiver<Option<ConversationSnapshot>>,
    pub(crate) agents_tx: watch::Sender<Option<Vec<view::AgentView>>>,
    pub(crate) models_tx: watch::Sender<Option<Vec<view::ModelView>>>,
    pub(crate) commands_tx: watch::Sender<Vec<view::SlashCommand>>,
    pub(crate) errors_tx: watch::Sender<Option<ClientError>>,
    pub(crate) conversation_tx: watch::Sender<Option<ConversationSnapshot>>,
    pub(crate) moves_tx: mpsc::UnboundedSender<ConversationMove>,
    pub(crate) selection: watch::Sender<Option<Option<String>>>,
    pub(crate) moves: Mutex<Option<mpsc::UnboundedReceiver<ConversationMove>>>,
    pub(crate) watch_abort: Mutex<Option<AbortGuard>>,
    pub(crate) sync_abort: Mutex<Option<AbortGuard>>,
}

pub(crate) struct AbortGuard(tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        if let Some(connections) = self.orchestrator.connections() {
            connections.shutdown();
        }
    }
}

/// Tells the screen of one step of the stream, as it came: the move first —
/// it is what says which rows of what follows are to be read again — then
/// what the engine says of the conversation.
fn tell(
    moves: &mpsc::UnboundedSender<ConversationMove>,
    conversation: &watch::Sender<Option<ConversationSnapshot>>,
    step: view::ConversationStep,
) {
    let _ = moves.send(step.moved);
    let _ = conversation.send(step.snapshot);
}

pub(crate) struct WatchSinks {
    pub(crate) agents_tx: watch::Sender<Option<Vec<view::AgentView>>>,
    pub(crate) models_tx: watch::Sender<Option<Vec<view::ModelView>>>,
    pub(crate) commands_tx: watch::Sender<Vec<view::SlashCommand>>,
    pub(crate) errors_tx: watch::Sender<Option<ClientError>>,
    pub(crate) conversation_tx: watch::Sender<Option<ConversationSnapshot>>,
    pub(crate) moves_tx: mpsc::UnboundedSender<ConversationMove>,
}

pub(crate) fn spawn_watch_loop(watch_bus: Bus, sinks: WatchSinks) -> AbortGuard {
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

#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<ClientInner>,
}

impl Client {
    fn boot(mode: BootMode) -> Self {
        let (paths, raw_url, credential, takeover, endpoint) = mode.parts();
        let override_dir = std::env::var_os("RIDE_BUNDLE_DIR").map(PathBuf::from);
        let override_mode = override_dir.is_some();
        let (orchestrator, url, ready, initial_sync) = if let Some(dir) = override_dir.as_deref() {
            let orchestrator = block_on_here(boot_client_orchestrator(
                &paths,
                credential.clone(),
                takeover,
                Some(endpoint.to_string()),
                Some(dir),
            ))
            .expect("client orchestrator boots");
            let bus = orchestrator.bus();
            let count = bus.mounted_modules().len();
            match block_on_here(bindings::init(&bus, raw_url.clone())) {
                Ok(resolved) => (
                    orchestrator,
                    resolved,
                    true,
                    BundleSyncState::Ready {
                        has_engine: true,
                        module_count: count,
                    },
                ),
                Err(_) => (
                    orchestrator,
                    raw_url,
                    false,
                    BundleSyncState::Ready {
                        has_engine: false,
                        module_count: count,
                    },
                ),
            }
        } else {
            let orchestrator = block_on_here(boot_thin_client_orchestrator(
                &paths,
                credential.clone(),
                takeover,
                Some(endpoint.to_string()),
            ))
            .expect("client orchestrator boots");
            (orchestrator, raw_url, false, BundleSyncState::Connecting)
        };
        let initial_ui_modules = override_dir
            .as_deref()
            .map(sync::ui_modules_from_override_dir)
            .unwrap_or_default();
        let bus = orchestrator.bus();
        let (engine_ready, _) = watch::channel(ready);
        let (sync_state, _) = watch::channel(initial_sync);
        let (ui_modules_tx, ui_modules) = watch::channel(initial_ui_modules);
        let (agents_tx, agents) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (commands_tx, commands) = watch::channel(Vec::new());
        let (errors_tx, errors) = watch::channel(None);
        let (conversation_tx, conversation) = watch::channel(None);
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let (selection_tx, selection_rx) = watch::channel(None);
        let guard = ready.then(|| {
            spawn_watch_loop(
                bus.clone(),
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
        let sandbox_dir = orchestrator
            .bundle_sandbox_for("ride-std-client")
            .unwrap_or_else(|| paths.module_sandbox("ride-std", "ride-std-client"));
        let inner = Arc::new(ClientInner {
            url,
            paths,
            credential,
            override_mode,
            orchestrator,
            bus,
            sandbox_dir,
            engine_ready,
            sync_state,
            ui_modules,
            ui_modules_tx,
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            mounted_hashes: Arc::new(Mutex::new(HashMap::new())),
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
            watch_abort: Mutex::new(guard),
            sync_abort: Mutex::new(None),
        });
        let weak = Arc::downgrade(&inner);
        if !override_mode {
            let sync_guard = sync::spawn_sync_loop(weak.clone());
            *inner.sync_abort.lock().unwrap_or_else(|e| e.into_inner()) = Some(sync_guard);
        }
        let mut selection = selection_rx;
        drop(wasm_executor().spawn(async move {
            while selection.changed().await.is_ok() {
                let Some(target) = selection.borrow_and_update().clone() else {
                    continue;
                };
                let Some(inner) = weak.upgrade() else { return };
                let bus = inner.bus.clone();
                let result = match target {
                    Some(id) => bindings::select(&bus, id).await,
                    None => bindings::unselect(&bus).await,
                };
                let _ = result;
            }
        }));
        Self { inner }
    }

    pub fn connect(url: Option<String>) -> Self {
        let paths = RidePaths::default();
        let resolved = url
            .or_else(|| Daemon::running_url(&paths))
            .unwrap_or_else(|| local_url(DEFAULT_PORT));
        Self::with_files(paths, resolved)
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self::with_files(RidePaths::default(), base_url)
    }

    pub fn with_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::boot(BootMode::Files {
            url: base_url.into(),
            paths,
        })
    }

    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::boot(BootMode::Token {
            url: base_url.into(),
            token: Arc::from(token.into()),
        })
    }

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    pub fn engine_ready(&self) -> bool {
        *self.inner.engine_ready.borrow()
    }

    pub fn engine_ready_stream(&self) -> watch::Receiver<bool> {
        self.inner.engine_ready.subscribe()
    }

    pub(crate) fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    pub(crate) fn bus(&self) -> &Bus {
        &self.inner.bus
    }

    pub fn paths(&self) -> &RidePaths {
        &self.inner.paths
    }

    fn sandbox_dir(&self) -> &Path {
        &self.inner.sandbox_dir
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

    /// The selected conversation as the engine last described it, when one
    /// is selected: what the agent is doing, the inbox, and how long the
    /// listing is.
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

    pub fn reconnect(&self) {
        if let Some(connections) = self.inner.orchestrator.connections() {
            connections.reconnect();
        }
    }

    pub async fn flush(&self) {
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

    /// One row of `agent_id`'s conversation by place, read from the engine as
    /// asked: what it answers is what a screen draws, and nothing here keeps it.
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

    /// Takes the conversation the engine answered with as the one a screen
    /// reads, without waiting for the stream to carry the same news.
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

    pub(crate) fn bundle_channel(&self) -> BundleChannel {
        self.orchestrator()
            .bundle_channel()
            .expect("a client orchestrator carries the bundle channel")
    }

    pub fn bundles_stream(&self) -> watch::Receiver<Option<Vec<BundleView>>> {
        self.bundle_channel().watch()
    }

    pub async fn version(&self) -> Result<Value, ClientError> {
        self.bundle_channel()
            .version()
            .await
            .map_err(ClientError::from)
    }

    pub async fn bundles(&self) -> Result<Vec<BundleView>, ClientError> {
        self.bundle_channel()
            .list()
            .await
            .map_err(ClientError::from)
    }

    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .bundle_channel()
            .install(zip, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.override_mode && report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .bundle_channel()
            .install_url(spec, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.override_mode && report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_upgrade(
        &self,
        name: &str,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        let report = self
            .bundle_channel()
            .upgrade(name, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.override_mode && report.enabled {
            let _ = self.sync_bundles().await;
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
            .bundle_channel()
            .set_enabled(name, enabled, approve)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.override_mode {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, ClientError> {
        let value = self
            .bundle_channel()
            .remove(name, purge)
            .await
            .map_err(ClientError::from)?;
        if !self.inner.override_mode {
            let _ = self.sync_bundles().await;
        }
        Ok(value)
    }

    /// Whether `path` is a media path a screen may draw, by the engine's
    /// rule. A screen that cannot ask draws nothing, so a failed call is
    /// `false`.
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
        Ok(match path.strip_prefix("/bundle") {
            Ok(rel) if rel.as_os_str().is_empty() => self.sandbox_dir().to_path_buf(),
            Ok(rel) => self.sandbox_dir().join(rel),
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
        ride_kernel::http_client::probe(url, token)
            .await
            .map_err(ClientError::from)
    }

    pub async fn login(url: &str, secret: &str) -> Result<String, ClientError> {
        ride_kernel::http_client::login(url, secret)
            .await
            .map_err(ClientError::from)
    }

    pub fn token_new(home: &Path) -> Result<(), ClientError> {
        ride_kernel::auth::TokenIssuer::new(&RidePaths::new(home).jwt_key())
            .map(drop)
            .map_err(|e| ClientError::Unauthorized(e.to_string()))
    }

    pub fn token_issue(home: &Path, ttl: u64) -> Result<String, ClientError> {
        ride_kernel::auth::TokenIssuer::load(&RidePaths::new(home).jwt_key())
            .and_then(|i| i.issue_access(std::time::Duration::from_secs(ttl)))
            .map_err(|e| ClientError::Unauthorized(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_boots_without_panic_when_home_has_no_engine() {
        let _rt = wasm_executor().enter();
        let dir = std::env::temp_dir().join(format!("ride-client-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp home");
        let client = Client::with_files(RidePaths::new(&dir), "http://127.0.0.1:1");
        if std::env::var_os("RIDE_BUNDLE_DIR").is_none() {
            assert!(!client.engine_ready());
        }
        drop(client);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blob_cache_verifies_sha256_and_evicts_corrupt_entries() {
        let dir = std::env::temp_dir().join(format!(
            "ride-blob-cache-{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"seed")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let payload = b"wasm-module-bytes";
        let digest = ride_kernel::bundle::sha256_hex(payload);

        sync::write_cached_blob(&dir, &digest, payload).expect("write valid blob");
        assert_eq!(
            sync::read_cached_blob(&dir, &digest).as_deref(),
            Some(&payload[..])
        );

        let path = sync::blob_path(&dir, &digest).expect("valid digest path");
        std::fs::write(&path, b"corrupted").expect("corrupt blob");
        assert_eq!(sync::read_cached_blob(&dir, &digest), None);
        assert!(!path.exists(), "corrupt blob must be evicted from cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_syncs_empty_daemon_without_blocking() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("ride-client-empty-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp home");
        let cfg = serde_json::json!({ "home": dir.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("empty daemon starts");
        let client = Client::with_files(
            RidePaths::new(&dir),
            format!("http://127.0.0.1:{}", hosted.port),
        );
        let ready = client
            .sync_bundles()
            .await
            .expect("sync against empty daemon");
        assert!(!ready);
        assert!(!client.engine_ready());
        assert_eq!(
            *client.sync_state().borrow(),
            BundleSyncState::Ready {
                has_engine: false,
                module_count: 0,
            }
        );
        drop(client);
        drop(hosted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_reports_sync_error_when_daemon_rejects_auth() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "ride-client-auth-err-{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"seed")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp home");
        let cfg = serde_json::json!({ "home": dir.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("empty daemon starts");
        let client =
            Client::with_token(format!("http://127.0.0.1:{}", hosted.port), "invalid-token");
        let mut watch = client.sync_state();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut observed = watch.borrow().clone();
        while !matches!(observed, BundleSyncState::Error { .. }) {
            let now = tokio::time::Instant::now();
            assert!(now < deadline, "timed out in sync state {observed:?}");
            let remaining = deadline - now;
            if tokio::time::timeout(remaining, watch.changed())
                .await
                .is_ok()
            {
                observed = watch.borrow_and_update().clone();
            }
        }
        let BundleSyncState::Error { message } = observed else {
            unreachable!();
        };
        assert!(
            message.contains("401"),
            "expected HTTP 401 in sync error, got `{message}`"
        );
        drop(client);
        drop(hosted);
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    #[test]
    fn write_cached_ui_verifies_sha_unpacks_and_blocks_traversal() {
        use std::io::Write;
        let tmp = std::env::temp_dir().join(format!("ride-ui-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("entry.js", opts).unwrap();
        writer.write_all(b"export const ok = true;").unwrap();
        let good_zip = writer.finish().unwrap().into_inner();
        let good_sha = ride_kernel::bundle::sha256_hex(&good_zip);

        let dir = sync::write_cached_ui(&tmp, &good_sha, &good_zip).expect("valid ui cache");
        assert!(dir.join("entry.js").is_file());
        assert!(sync::has_cached_ui(&tmp, &good_sha));
        assert!(sync::write_cached_ui(&tmp, &"0".repeat(64), &good_zip).is_err());

        let mut evil = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        evil.start_file("../escape.js", opts).unwrap();
        evil.write_all(b"bad").unwrap();
        let evil_zip = evil.finish().unwrap().into_inner();
        let evil_sha = ride_kernel::bundle::sha256_hex(&evil_zip);
        assert!(sync::write_cached_ui(&tmp, &evil_sha, &evil_zip).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_syncs_ui_blob_from_daemon_into_client_cache() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let stamp = format!(
            "{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"pull-ui-blob")
        );
        let daemon_home = std::env::temp_dir().join(format!("ride-daemon-ui-{stamp}"));
        let client_home = std::env::temp_dir().join(format!("ride-client-ui-{stamp}"));
        let seed_src = std::env::temp_dir().join(format!("ride-seed-ui-{stamp}"));
        let _ = std::fs::remove_dir_all(&daemon_home);
        let _ = std::fs::remove_dir_all(&client_home);
        let _ = std::fs::remove_dir_all(&seed_src);
        std::fs::create_dir_all(&daemon_home).unwrap();
        std::fs::create_dir_all(&client_home).unwrap();
        std::fs::create_dir_all(seed_src.join("ui")).unwrap();

        std::fs::write(
            seed_src.join("bundle.json"),
            serde_json::json!({
                "name": "ui-only-bundle",
                "version": "0.1.0",
                "protocol": "0.1.0",
                "modules": [{
                    "name": "ui-only-mod",
                    "version": "0.1.0",
                    "target": "kernel",
                    "phase": "extension",
                    "ui": {
                        "trust": "trusted",
                        "mode": "esm",
                        "assets": "ui",
                        "entry": "ui/entry.js",
                        "capabilities": ["agent.read"],
                        "routes": [{
                            "path": "/demo",
                            "title": "Demo",
                            "placement": "sidebar"
                        }]
                    }
                }]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(seed_src.join("ui/entry.js"), b"export function mount() {}").unwrap();

        let daemon_paths = RidePaths::new(&daemon_home);
        let client_paths = RidePaths::new(&client_home);
        ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, &seed_src)
            .expect("seed ui bundle");

        let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("daemon starts");
        std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

        let client = Client::with_files(
            client_paths.clone(),
            format!("http://127.0.0.1:{}", hosted.port),
        );
        let ready = client.sync_bundles().await.expect("sync returns ok");
        assert!(
            !ready,
            "no ride-std-client mounted so engine_ready is false"
        );
        let ui_modules = client.current_ui_modules();
        assert_eq!(ui_modules.len(), 1);
        assert_eq!(ui_modules[0].bundle, "ui-only-bundle");
        assert_eq!(ui_modules[0].module, "ui-only-mod");
        let cache_dir = ui_modules[0]
            .cache_dir
            .as_ref()
            .expect("ui cached on client");
        assert!(cache_dir.starts_with(client_paths.client_ui_cache()));
        assert!(cache_dir.join("entry.js").is_file());

        drop(client);
        drop(hosted);
        let _ = std::fs::remove_dir_all(&daemon_home);
        let _ = std::fs::remove_dir_all(&client_home);
        let _ = std::fs::remove_dir_all(&seed_src);
    }
}
