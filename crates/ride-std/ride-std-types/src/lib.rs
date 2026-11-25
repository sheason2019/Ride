pub mod bindings;
pub mod replica;
pub mod view {
    pub use crate::bindings::exports::ride::std_client::view::*;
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
use bindings::ApiError as ViewApiError;
pub use bindings::{ClientError, ExternalError};
use futures::stream::{BoxStream, StreamExt};
pub use replica::{ConversationMove, PromptLoad, ReplicaHandle};
use ride_kernel::auth::ClientCredential;
use ride_kernel::bundle::channel::BundleChannel;
use ride_kernel::bundle::{BundleReport, BundleView};
use ride_kernel::host::{DEFAULT_PORT, Daemon, RidePaths, boot_client_orchestrator, local_url};
use ride_kernel::wasm::wasm_executor;
use ride_kernel::{Bus, KernelError, Orchestrator};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{mpsc, watch};

impl ClientError {
    /// The HTTP status a screen should show, derived from the variant the WIT
    /// contract chose. `Other` keeps whatever status its third-party producer
    /// sent rather than inventing one.
    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Unauthorized(_) => Some(401),
            ClientError::Api(err) => Some(err.status),
            ClientError::InvalidRequest(_)
            | ClientError::AgentNameTaken(_)
            | ClientError::UnknownModel(_)
            | ClientError::NoModel(_)
            | ClientError::UnknownRecord(_)
            | ClientError::UnknownCommand(_)
            | ClientError::Usage(_) => Some(400),
            ClientError::AgentBusy(_) => Some(409),
            ClientError::UnknownAgent(_) | ClientError::UnknownAsset(_) => Some(404),
            ClientError::Other(err) => err.status,
            _ => None,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, ClientError::Unauthorized(_))
    }

    /// The message alone, for callers that only report text.
    pub fn message(&self) -> String {
        match self {
            ClientError::Unauthorized(message)
            | ClientError::Transport(message)
            | ClientError::Stream(message)
            | ClientError::Credential(message)
            | ClientError::InvalidUrl(message)
            | ClientError::InvalidRequest(message)
            | ClientError::AgentBusy(message)
            | ClientError::UnknownAgent(message)
            | ClientError::UnknownAsset(message)
            | ClientError::AgentNameTaken(message)
            | ClientError::UnknownModel(message)
            | ClientError::NoModel(message)
            | ClientError::UnknownRecord(message)
            | ClientError::UnknownCommand(message)
            | ClientError::Usage(message)
            | ClientError::Closed(message)
            | ClientError::Uninitialized(message) => message.clone(),
            ClientError::Api(err) => err.message.clone(),
            ClientError::Other(err) => err.message.clone(),
        }
    }
}

/// A native kernel failure is a client failure at the WIT boundary. Known
/// variants map to the client's typed vocabulary; everything else keeps its
/// code, status and detail in `Other` so nothing is silently dropped.
impl From<KernelError> for ClientError {
    fn from(err: KernelError) -> Self {
        if err.is_unauthorized() {
            return ClientError::Unauthorized(err.reason());
        }
        match &err {
            KernelError::Http { status, .. } => ClientError::Api(ViewApiError {
                status: *status,
                message: err.reason(),
            }),
            KernelError::Invalid(_) => ClientError::InvalidRequest(err.reason()),
            KernelError::Transport(_) => ClientError::Transport(err.reason()),
            _ => ClientError::Other(ExternalError {
                code: err.code().into(),
                message: err.reason(),
                status: err.status(),
                detail: err.detail().map(str::to_string),
            }),
        }
    }
}

pub type DaemonClient = Client;
pub type KernelClient = Client;
pub(crate) fn block_on_here<F: std::future::Future>(future: F) -> F::Output {
    futures::executor::block_on(tokio::task::coop::unconstrained(future))
}
enum BootMode {
    Files { url: String, paths: RidePaths },
    Token { url: String, token: Arc<str> },
}
impl BootMode {
    fn parts(
        &self,
    ) -> (
        RidePaths,
        String,
        ClientCredential,
        bool,
        view::InitMode,
        &str,
    ) {
        match self {
            Self::Files { url, paths } => (
                paths.clone(),
                url.clone(),
                ClientCredential::key(paths).expect("this home's signing key opens"),
                true,
                view::InitMode::Files,
                url,
            ),
            Self::Token { url, token } => (
                RidePaths::default(),
                url.clone(),
                ClientCredential::Token(Arc::clone(token)),
                false,
                view::InitMode::Token,
                url,
            ),
        }
    }
}
fn bundle_override_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        return Some(PathBuf::from(dir));
    }
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/wasm32-wasip2/release");
    (built.is_dir() && built.join("bundle.json").is_file()).then_some(built)
}
struct ClientInner {
    url: String,
    orchestrator: Orchestrator,
    bus: Bus,
    sandbox_dir: PathBuf,
    agents: watch::Receiver<Option<Vec<view::AgentView>>>,
    models: watch::Receiver<Option<Vec<view::ModelView>>>,
    errors: watch::Receiver<Option<ClientError>>,
    history: watch::Receiver<Option<ReplicaHandle>>,
    prompt_caches: replica::PromptCaches,
    prompt_ready: watch::Sender<u64>,
    selection: watch::Sender<Option<Option<String>>>,
    moves: Mutex<Option<mpsc::UnboundedReceiver<ConversationMove>>>,
    _abort: AbortGuard,
}
struct AbortGuard(tokio::task::AbortHandle);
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
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}
impl Client {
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
    fn boot(mode: BootMode) -> Self {
        let (paths, url, credential, takeover, init_mode, endpoint) = mode.parts();
        let orchestrator = block_on_here(boot_client_orchestrator(
            &paths,
            credential,
            takeover,
            Some(endpoint.to_string()),
            bundle_override_dir().as_deref(),
        ))
        .expect("ride_std.wasm client orchestrator boots");
        let bus = orchestrator.bus();
        let url = block_on_here(bindings::init(&bus, init_mode, Some(url)))
            .expect("ride_std.wasm client.init succeeds");
        let (agents_tx, agents) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (errors_tx, errors) = watch::channel(None);
        let (history_tx, history) = watch::channel(None);
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let (prompt_tx, _) = watch::channel(0u64);
        let (selection_tx, selection_rx) = watch::channel(None);
        let caches: replica::PromptCaches = Arc::default();
        let inner_caches = Arc::clone(&caches);
        let watch_bus = bus.clone();
        let watch_prompt = prompt_tx.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let Ok(mut stream) = bindings::watch(&watch_bus).await else {
                    return;
                };
                let mut previous = None;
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
                        view::WatchEvent::Conversation(snapshot) => {
                            let _ = history_tx.send(
                                replica::conversation_replica(
                                    &watch_bus,
                                    &caches,
                                    &watch_prompt,
                                    &moves_tx,
                                    &mut previous,
                                    snapshot,
                                )
                                .await,
                            );
                        }
                    }
                }
            })
            .abort_handle();
        let sandbox_dir = orchestrator
            .bundle_sandbox_for("ride-std-client")
            .unwrap_or_else(|| paths.bundle_sandbox("ride-std"));
        let inner = Arc::new(ClientInner {
            url,
            orchestrator,
            bus,
            sandbox_dir,
            agents,
            models,
            errors,
            history,
            prompt_caches: inner_caches,
            prompt_ready: prompt_tx,
            selection: selection_tx,
            moves: Mutex::new(Some(moves_rx)),
            _abort: AbortGuard(abort),
        });
        let weak = Arc::downgrade(&inner);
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
    pub fn url(&self) -> &str {
        &self.inner.url
    }
    pub fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }
    pub fn bus(&self) -> &Bus {
        &self.inner.bus
    }
    pub fn sandbox_dir(&self) -> &Path {
        &self.inner.sandbox_dir
    }
    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<view::AgentView>>> {
        self.inner.agents.clone()
    }
    pub fn models(&self) -> watch::Receiver<Option<Vec<view::ModelView>>> {
        self.inner.models.clone()
    }
    pub fn errors(&self) -> watch::Receiver<Option<ClientError>> {
        self.inner.errors.clone()
    }
    pub fn history(&self) -> watch::Receiver<Option<ReplicaHandle>> {
        self.inner.history.clone()
    }
    pub fn prompt_ready(&self) -> watch::Receiver<u64> {
        self.inner.prompt_ready.subscribe()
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
        let cache = self
            .inner
            .prompt_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned();
        let Some(cache) = cache else {
            return replica::fetch_prompt(self.bus(), agent_id, index);
        };
        replica::read_prompt(self.bus(), &cache, None, agent_id, index)
    }
    pub fn watch_row(&self, agent_id: &str, index: usize) -> BoxStream<'static, ()> {
        let bus = self.bus().clone();
        let caches = Arc::clone(&self.inner.prompt_caches);
        let id = agent_id.to_string();
        let watched = id.clone();
        Box::pin(async_stream::stream! {
            let Ok(mut stream) = bindings::watch_row(&bus, id, index as u64).await else { return };
            // The first tick only says the feed is open; the row was read when
            // the handle was made, so it is not stale yet.
            let mut started = false;
            while let Some(()) = stream.next().await {
                if started && let Some(cache) = caches
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&watched)
                    .cloned()
                {
                    cache.lock().unwrap_or_else(|e| e.into_inner()).evict(index);
                }
                started = true;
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
            media: media
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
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
    pub async fn agent_self(&self, id: &str) -> Result<String, ClientError> {
        Ok(
            serde_json::to_string(&bindings::self_state(self.bus(), id.to_string()).await?)
                .unwrap_or_default(),
        )
    }
    pub async fn send_chat(
        &self,
        agent_id: &str,
        text: &str,
        media: &[PathBuf],
    ) -> Result<(), ClientError> {
        let mut urls = Vec::new();
        for file in media {
            let name = file.to_string_lossy();
            if name.starts_with("asset:")
                || name.starts_with("http://")
                || name.starts_with("https://")
            {
                urls.push(name.into_owned());
            } else {
                urls.push(self.upload_media(agent_id, file).await?);
            }
        }
        let draft = view::MessageDraft {
            text: text.to_string(),
            media: urls,
            display_text: text.to_string(),
        };
        bindings::send_chat(self.bus(), agent_id.to_string(), draft.clone()).await?;
        // The send returns once the write is in this client's copy; the
        // optimistic entry arrives on the watch stream. Wait for it to reach
        // the replica a screen reads so a following inbox read cannot race it.
        let mut history = self.history();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let landed = history.borrow().as_ref().is_some_and(|replica| {
                replica.agent_id() == Some(agent_id)
                    && replica.inbox().iter().any(|entry| entry.text == draft.text)
            });
            if landed || tokio::time::Instant::now() >= deadline {
                break;
            }
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(50), history.changed()).await;
        }
        Ok(())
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
    fn bundle_channel(&self) -> BundleChannel {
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
        self.bundle_channel()
            .install(zip, approve)
            .await
            .map_err(ClientError::from)
    }
    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, ClientError> {
        self.bundle_channel()
            .set_enabled(name, enabled, approve)
            .await
            .map_err(ClientError::from)
    }
    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, ClientError> {
        self.bundle_channel()
            .remove(name, purge)
            .await
            .map_err(ClientError::from)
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
    pub async fn upload_media(&self, scope: &str, file: &Path) -> Result<String, ClientError> {
        bindings::upload_media(
            self.bus(),
            scope.to_string(),
            file.to_string_lossy().into_owned(),
        )
        .await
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
    pub fn default_meta() -> &'static view::ClientMeta {
        static META: OnceLock<view::ClientMeta> = OnceLock::new();
        META.get_or_init(|| view::ClientMeta {
            efforts: Vec::new(),
            api_types: Vec::new(),
            default_api_type: String::new(),
            commands: Vec::new(),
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
    pub fn menu_matching(&self, input: &str) -> (String, Vec<view::SlashCommand>) {
        let items = block_on_here(bindings::menu_matching(self.bus(), input.to_string()))
            .unwrap_or_default();
        (serde_json::to_string(&items).unwrap_or_default(), items)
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
    pub fn line_of(name: &str, args: &str) -> String {
        if args.is_empty() {
            format!("/{name}")
        } else {
            format!("/{name} {args}")
        }
    }
    pub fn is_safe_relative(path: &str) -> bool {
        let p = path.trim().replace('\\', "/");
        !p.is_empty()
            && !p.starts_with('/')
            && !p.contains('\0')
            && p.split('/')
                .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(':'))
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
    pub fn stored_token(home: &Path, url: &str) -> Option<String> {
        ride_kernel::http_client::stored_token(home, url)
    }
    pub fn remember_token(home: &Path, url: &str, token: &str) -> Result<(), ClientError> {
        ride_kernel::http_client::remember_token(home, url, token).map_err(ClientError::from)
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
pub fn parse_slash(line: &str) -> Option<(String, &str)> {
    let rest = line.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then(|| (name.to_lowercase(), args.trim()))
}
pub fn line_of(name: &str, args: &str) -> String {
    Client::line_of(name, args)
}

#[cfg(test)]
mod error_mapping_tests {
    use super::*;

    #[test]
    fn kernel_errors_keep_their_variant_message_status_and_detail() {
        let auth: ClientError = KernelError::Unauthorized("no token".into()).into();
        assert_eq!(auth, ClientError::Unauthorized("no token".into()));
        assert_eq!(auth.message(), "no token");
        assert_eq!(auth.status(), Some(401));
        assert!(auth.is_unauthorized());

        let transport: ClientError = KernelError::Transport("link closed".into()).into();
        assert_eq!(transport, ClientError::Transport("link closed".into()));
        assert_eq!(transport.message(), "link closed");
        assert_eq!(transport.status(), None);

        let api: ClientError = KernelError::Http {
            status: 502,
            message: "bad gateway".into(),
        }
        .into();
        assert_eq!(
            api,
            ClientError::Api(ViewApiError {
                status: 502,
                message: "bad gateway".into(),
            })
        );
        assert_eq!(api.message(), "bad gateway");
        assert_eq!(api.status(), Some(502));

        let invalid: ClientError = KernelError::Invalid("bad id".into()).into();
        assert_eq!(invalid, ClientError::InvalidRequest("bad id".into()));
        assert_eq!(invalid.status(), Some(400));

        let trapped: ClientError = KernelError::trapped("ride-mod-media", "boom").into();
        assert_eq!(trapped.message(), "boom");
        assert_eq!(trapped.status(), Some(500));
        let ClientError::Other(external) = trapped else {
            panic!("a trap has no client variant; it must keep its code and detail");
        };
        assert_eq!(external.code, "module_trapped");
        assert_eq!(external.detail.as_deref(), Some("ride-mod-media"));
    }
}
