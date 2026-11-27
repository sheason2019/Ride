//! This screen's own handle on the engine: the `ride:std-client` interfaces
//! bound in [`bindings`], the client that boots the engine and fans what it
//! says into the channels a screen reads, and the calls a screen makes. The
//! Flutter host keeps a client of its own with the same shape.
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
use ride_kernel::host::{DEFAULT_PORT, Daemon, RidePaths, boot_client_orchestrator, local_url};
use ride_kernel::wasm::wasm_executor;
use ride_kernel::{Bus, Orchestrator};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};
pub type DaemonClient = Client;
pub(crate) fn block_on_here<F: std::future::Future>(future: F) -> F::Output {
    futures::executor::block_on(tokio::task::coop::unconstrained(future))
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
struct ClientInner {
    url: String,
    orchestrator: Orchestrator,
    bus: Bus,
    agents: watch::Receiver<Option<Vec<view::AgentView>>>,
    models: watch::Receiver<Option<Vec<view::ModelView>>>,
    commands: watch::Receiver<Vec<view::SlashCommand>>,
    errors: watch::Receiver<Option<ClientError>>,
    conversation: watch::Receiver<Option<ConversationSnapshot>>,
    conversation_tx: watch::Sender<Option<ConversationSnapshot>>,
    moves_tx: mpsc::UnboundedSender<ConversationMove>,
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
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}
impl Client {
    fn boot(mode: BootMode) -> Self {
        let (paths, url, credential, takeover, endpoint) = mode.parts();
        let orchestrator = block_on_here(boot_client_orchestrator(
            &paths,
            credential,
            takeover,
            Some(endpoint.to_string()),
            // The engine is the bundle the environment names, else one
            // installed under the home; nothing here guesses a build tree.
            std::env::var_os("RIDE_BUNDLE_DIR")
                .map(PathBuf::from)
                .as_deref(),
        ))
        .expect("the orchestrator hosting ride_std_client.wasm boots");
        let bus = orchestrator.bus();
        let url = block_on_here(bindings::init(&bus, url)).expect(
            "ride_std_client.wasm init succeeds; the engine is the bundle RIDE_BUNDLE_DIR names, else one installed under the home (BUILD.md section 1)",
        );
        let (agents_tx, agents) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (commands_tx, commands) = watch::channel(Vec::new());
        let (errors_tx, errors) = watch::channel(None);
        let (conversation_tx, conversation) = watch::channel(None);
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let (selection_tx, selection_rx) = watch::channel(None);
        let watch_bus = bus.clone();
        let watch_conversation = conversation_tx.clone();
        let watch_moves = moves_tx.clone();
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
        let inner = Arc::new(ClientInner {
            url,
            orchestrator,
            bus,
            agents,
            models,
            commands,
            errors,
            conversation,
            conversation_tx,
            moves_tx,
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

    fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    fn bus(&self) -> &Bus {
        &self.inner.bus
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

    pub async fn send_chat(
        &self,
        agent_id: &str,
        text: &str,
        media: &[PathBuf],
    ) -> Result<(), ClientError> {
        let draft = view::MessageDraft {
            text: text.to_string(),
            media: media
                .iter()
                .map(|file| file.to_string_lossy().into_owned())
                .collect(),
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

    pub async fn reload_config(&self) -> Result<view::ReloadOutcome, ClientError> {
        bindings::reload_config(self.bus()).await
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
