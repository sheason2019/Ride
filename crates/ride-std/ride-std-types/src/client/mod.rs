//! Host-side client proxy ([`KernelClient`] / [`DaemonClient`] and
//! [`ReplicaHandle`]) driving `ride_std.wasm` (`ModuleTarget::Client`) inside
//! Wasmtime 50.
//!
//! All native UI shells (`ride-cli`, `ride-ratatui`, `ride-flutter`) talk
//! exclusively through [`KernelClient`] and WIT-generated types; none of them
//! link `ride-std` natively.
//!
//! The pieces live beside this file and are re-exported here, so every path
//! that reads `crate::client::X` keeps working:
//!
//! * `replica` — the conversation replica a screen draws and the moves it
//!   hears about;
//! * `prompt` — the row cache a replica reads;
//! * `bundles` — the code-bundle door on the client side;
//! * `slash` — the slash catalog and the menu that narrows it;
//! * `format` — how a state, a token count, and a media reference read.
//!
//! Those files are this module's layout, not its interface: what a caller may
//! name is what the re-exports here say.

use crate::client::prompt::PromptCaches;
use crate::std_bindings::exports::ride::std::session_stream::WatchEvent;
use ride_kernel::auth::{ClientCredential, TokenIssuer};
use ride_kernel::host::{DEFAULT_PORT, Daemon, RidePaths, boot_client_orchestrator, local_url};

use crate::std_bindings::{
    ClientInit, InitMode, SessionAction, SessionContext, SessionOutput, client_watch,
};
use crate::view::{AgentState, AgentView, MessageDraft, ModelView, PromptView};
use futures::stream::StreamExt;
use ride_kernel::wasm::wasm_executor;
use ride_kernel::{Bus, BusError, Orchestrator};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use tokio::sync::{mpsc, watch};

/// Alias matching the client surface used across CLI, TUI, GUI, and tests.
pub type DaemonClient = KernelClient;

// The files below are this module's own layout, not its interface: what a
// caller may name is what the `pub use` lines say.
mod agents;
mod bundles;
mod format;
mod meta;
mod prompt;
mod replica;
mod settings;
mod slash;
mod view;

pub use format::{MAX_MEDIA_BYTES, image_type, is_busy, state_label, time_label};
pub use prompt::PromptLoad;
use replica::conversation_replica;
pub use replica::{ConversationMove, ReplicaHandle};
pub use slash::{ClientMeta, ReloadOutcome, SlashAnswer};

/// One HTTP client for every request this crate makes to a daemon.
///
/// Blocks this thread on a future that reaches into `ride_std.wasm`.
///
/// A screen renders on a tokio worker, so the future it waits on here is
/// polled from inside a task: every tokio primitive that future awaits takes
/// one step off that task's cooperative budget, and tokio hands back a
/// `Pending` once the 128 are spent, meaning to be repolled by its scheduler.
/// `futures::executor::block_on` has no scheduler — only this thread can
/// repoll — so that `Pending` turns the park into a spin at 100% CPU that
/// never returns. A frame that reads 128 rows reaches it exactly, and the
/// client freezes for good.
///
/// `unconstrained` is the fix: the budget is not drawn down, so the only
/// `Pending` left is one a real wake will come back for, and a real wake is
/// the thread that owns the answer. The wait is the answer's own latency.
pub(crate) fn block_on_here<F: std::future::Future>(future: F) -> F::Output {
    futures::executor::block_on(tokio::task::coop::unconstrained(future))
}

/// How a client attaches to its daemon, as the boot itself needs it: the two
/// ways differ in whose key signs the credential, whether the engine may take
/// a crashed embedded daemon over, and which home the engine file comes from.
enum BootMode {
    /// This machine's own daemon: the credential is the home's signing key,
    /// and the engine comes from that home.
    Files { url: String, paths: RidePaths },
    /// A daemon reached over somebody else's network: the caller handed over
    /// a token, so no key is read and no bundle is taken over.
    Token { url: String, token: Arc<str> },
}

impl BootMode {
    fn paths(&self) -> RidePaths {
        match self {
            Self::Files { paths, .. } => paths.clone(),
            Self::Token { .. } => RidePaths::default(),
        }
    }

    fn url(&self) -> &str {
        match self {
            Self::Files { url, .. } | Self::Token { url, .. } => url,
        }
    }

    fn credential(&self, paths: &RidePaths) -> ClientCredential {
        match self {
            Self::Files { .. } => {
                ClientCredential::key(paths).expect("this home's signing key opens")
            }
            Self::Token { token, .. } => ClientCredential::Token(Arc::clone(token)),
        }
    }

    /// Whether the engine may take a crashed embedded daemon over — the local
    /// home's own daemon, if one is already listening on this machine's port.
    ///
    /// A token boot is a guest on somebody else's daemon, so there is nothing
    /// local for it to take over and the engine must not try.
    fn takes_over_embedded(&self) -> bool {
        matches!(self, Self::Files { .. })
    }

    fn init_mode(&self) -> InitMode {
        match self {
            Self::Files { .. } => InitMode::Files,
            Self::Token { .. } => InitMode::Token,
        }
    }
}

/// The development bundle directory: an explicit `RIDE_BUNDLE_DIR`, else the
/// build tree of this checkout when it exists. A shipped app has the bundle
/// installed on disk and needs neither.
fn bundle_override_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        return Some(PathBuf::from(dir));
    }
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/wasm32-wasip2/release");
    // This crate's build script stages bundle.json beside the wasm; at runtime
    // we only read that directory, never write into it.
    if built.is_dir() && built.join("bundle.json").is_file() {
        Some(built)
    } else {
        None
    }
}

fn utility_bus() -> &'static Bus {
    static UTILITY: LazyLock<Orchestrator> = LazyLock::new(|| {
        let paths = RidePaths::default();
        let credential = ClientCredential::key(&paths).expect("this home's signing key opens");
        let override_dir = bundle_override_dir();
        block_on_here(boot_client_orchestrator(
            &paths,
            credential,
            true,
            None,
            override_dir.as_deref(),
        ))
        .expect("utility ride_std.wasm client boots")
    });
    static BUS: OnceLock<Bus> = OnceLock::new();
    BUS.get_or_init(|| UTILITY.bus())
}

/// The most recently booted client, so static metadata reuses its instance
/// instead of compiling a third copy of the same Wasm module.
static ACTIVE_CLIENT: LazyLock<Mutex<Option<Weak<ClientInner>>>> =
    LazyLock::new(|| Mutex::new(None));

fn active_client() -> Option<KernelClient> {
    ACTIVE_CLIENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(Weak::upgrade)
        .map(|inner| KernelClient { inner })
}

struct ClientInner {
    url: String,
    orchestrator: Orchestrator,
    bus: Bus,
    sandbox_dir: PathBuf,
    agents: watch::Receiver<Option<Vec<AgentView>>>,
    models: watch::Receiver<Option<Vec<ModelView>>>,
    errors: watch::Receiver<Option<BusError>>,
    history: watch::Receiver<Option<ReplicaHandle>>,
    /// One row cache per agent, shared by every handle of its conversation.
    prompt_caches: PromptCaches,
    /// Bumped whenever a background row fetch lands in a prompt cache.
    prompt_ready: tokio::sync::watch::Sender<u64>,
    /// The newest conversation the screens asked for: `None` means no request
    /// yet, `Some(None)` means unselect. One consumer applies it in order,
    /// folding the switches queued while the Wasm actor was busy.
    selection: watch::Sender<Option<Option<String>>>,
    moves: Mutex<Option<mpsc::UnboundedReceiver<ConversationMove>>>,
    _watch_abort: AbortGuard,
}

struct AbortGuard(tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        // The last handle to this client is gone: end its link and the
        // redialer that keeps it, so a dropped client leaves no socket
        // dialing, and no task, for nobody.
        if let Some(connections) = self.orchestrator.connections() {
            connections.shutdown();
        }
    }
}

/// Host proxy to a dedicated `ride_std.wasm` (`ModuleTarget::Client`) instance.
#[derive(Clone)]
pub struct KernelClient {
    inner: Arc<ClientInner>,
}

impl KernelClient {
    /// A receiver woken whenever a row fetched in the background is cached.
    pub fn prompt_ready(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.prompt_ready.subscribe()
    }

    /// Connects to `url`, or discovers this machine's running daemon (falling
    /// back to `http://127.0.0.1:17433`).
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
        let paths = mode.paths();
        let credential = mode.credential(&paths);
        let override_dir = bundle_override_dir();
        let orchestrator = block_on_here(boot_client_orchestrator(
            &paths,
            credential,
            mode.takes_over_embedded(),
            Some(mode.url().to_string()),
            override_dir.as_deref(),
        ))
        .expect("ride_std.wasm client orchestrator boots");
        let bus = orchestrator.bus();

        let session_ctx = SessionContext {
            state: Vec::new(),
            action: SessionAction::Init(ClientInit {
                mode: mode.init_mode(),
                url: Some(mode.url().to_string()),
            }),
            output: None,
        };
        let session = block_on_here(bus.slice_call::<_, SessionContext>(
            ride_std_core::channels::CLIENT_SESSION,
            &session_ctx,
        ))
        .expect("ride_std.wasm client.init succeeds");
        let url = match session.output {
            Some(SessionOutput::Initialized(url)) => url,
            _ => String::new(),
        };

        let (agents_tx, agents) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (errors_tx, errors) = watch::channel(None);
        let (history_tx, history) = watch::channel(None);
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let (prompt_tx, _) = watch::channel(0u64);
        let (selection_tx, selection_rx) = watch::channel(None);
        let prompt_caches: PromptCaches = Arc::default();
        let watch_caches = Arc::clone(&prompt_caches);
        let watch_prompt_tx = prompt_tx.clone();

        let watch_bus = bus.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let Ok(mut stream) = client_watch(&watch_bus).await else {
                    return;
                };
                let mut previous: Option<(usize, Option<String>, Option<AgentState>)> = None;
                while let Some(item) = stream.next().await {
                    let event = match item {
                        Ok(event) => event,
                        Err(err) => {
                            let _ = errors_tx.send(Some(err));
                            break;
                        }
                    };
                    match event {
                        WatchEvent::Agents(list) => {
                            let _ = agents_tx.send(Some(list));
                        }
                        WatchEvent::Models(list) => {
                            let _ = models_tx.send(Some(list));
                        }
                        WatchEvent::Errors(err) => {
                            let _ = errors_tx.send(err);
                        }
                        WatchEvent::Conversation(snapshot) => {
                            let _ = history_tx.send(
                                conversation_replica(
                                    &watch_bus,
                                    &watch_caches,
                                    &watch_prompt_tx,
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

        let inner = Arc::new(ClientInner {
            url,
            orchestrator,
            bus,
            sandbox_dir: paths.bundle_sandbox("ride-std"),
            agents,
            models,
            errors,
            history,
            prompt_caches,
            prompt_ready: prompt_tx,
            selection: selection_tx,
            moves: Mutex::new(Some(moves_rx)),
            _watch_abort: AbortGuard(abort),
        });
        *ACTIVE_CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&inner));
        // One consumer applies selection wishes in the order they were made.
        // A watch channel keeps only the newest wish, so switches that piled
        // up behind a busy Wasm actor collapse into the last one.
        let weak = Arc::downgrade(&inner);
        let mut selection = selection_rx;
        drop(wasm_executor().spawn(async move {
            while selection.changed().await.is_ok() {
                let Some(target) = selection.borrow_and_update().clone() else {
                    continue;
                };
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let client = KernelClient { inner };
                let result = match target {
                    Some(id) => client.session(SessionAction::Select(id)).await,
                    None => client.session(SessionAction::Unselect).await,
                };
                let _ = result;
                drop(client);
            }
        }));
        Self { inner }
    }
}

impl KernelClient {
    // ---- Instance State & Streams ----

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    pub(crate) async fn session(&self, action: SessionAction) -> Result<SessionContext, BusError> {
        self.inner
            .bus
            .slice_call(
                ride_std_core::channels::CLIENT_SESSION,
                &SessionContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            )
            .await
    }

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<AgentView>>> {
        self.inner.agents.clone()
    }

    pub fn models(&self) -> watch::Receiver<Option<Vec<ModelView>>> {
        self.inner.models.clone()
    }

    pub fn errors(&self) -> watch::Receiver<Option<BusError>> {
        self.inner.errors.clone()
    }

    pub fn history(&self) -> watch::Receiver<Option<ReplicaHandle>> {
        self.inner.history.clone()
    }

    /// The conversation moves this client has not handed out yet: which rows
    /// moved, or the live state beside them. The TUI takes it once; the GUI
    /// reads it from its own event pump.
    pub fn take_moves(&self) -> Option<mpsc::UnboundedReceiver<ConversationMove>> {
        self.inner
            .moves
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

fn temp_path(prefix: &str, extension: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("{prefix}-{stamp}.{extension}"))
}

#[cfg(test)]
mod tests {
    use super::KernelClient;

    /// An empty box and a message name no command, so the menu they offer is
    /// empty: a menu that listed the whole catalog there was open on every
    /// screen, before a line named anything.
    #[test]
    fn a_line_that_names_no_command_offers_no_menu() {
        for line in ["", "   ", "hello", "/ ", "/help now", "hi /help", "/a\nb"] {
            assert!(
                KernelClient::menu_matching(line).1.is_empty(),
                "{line:?} offered a menu it should not"
            );
        }
    }

    /// A line on its way to a name still offers one, from its opening `/` to
    /// the prefix typed so far.
    #[test]
    fn a_line_naming_a_command_offers_its_matches() {
        let offered = |line: &str| -> Vec<String> {
            KernelClient::menu_matching(line)
                .1
                .into_iter()
                .map(|command| command.name)
                .collect()
        };
        assert!(offered("/").contains(&"help".to_string()));
        assert_eq!(offered("/re"), ["reload"]);
        assert_eq!(offered("/HELP"), ["help"]);
        assert_eq!(offered("  /he"), ["help"]);
    }
}
