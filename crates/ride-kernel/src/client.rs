//! Host-side client proxy ([`KernelClient`] / [`DaemonClient`] and
//! [`ReplicaHandle`]) driving `ride_std.wasm` (`ModuleTarget::Client`) inside
//! Wasmtime 50.
//!
//! All native UI shells (`ride-cli`, `ride-ratatui`, `ride-flutter`) talk
//! exclusively through [`KernelClient`] and WIT-generated types; none of them
//! link `ride-std` natively.

use crate::auth::{ClientCredential, SESSION_COOKIE, Stretch, TokenIssuer, proof};
use crate::host::{
    DEFAULT_PORT, Daemon, RidePaths, boot_client_orchestrator, local_url, ride_std_wasm_bytes,
};
use crate::std_bindings::exports::ride::std::session_stream::WatchEvent;
use crate::std_bindings::{
    AgentsAction, AgentsContext, AgentsOutput, BundleExportRequest, ChatAction, ChatContext,
    ChatOutput, ChatSend, ClientInit, CreateAgentRequest, EffortAssignment, InitMode, MediaRef,
    MediaUpload, ModelAssignment, PromptQuery, SessionAction, SessionContext, SessionOutput,
    SettingsAction, SettingsContext, SettingsOutput, SlashAction, SlashContext, SlashInvocation,
    client_watch, client_watch_row,
};
use crate::view::{
    AgentState, AgentView, ChatPart, MessageDraft, ModelView, PromptStatus, PromptView,
    SlashCommand, ToolStatus,
};
use crate::wasm::wasm_executor;
use crate::{Bus, BusError, Orchestrator};
use futures::stream::{BoxStream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use tokio::sync::{mpsc, watch};

/// Alias matching the client surface used across CLI, TUI, GUI, and tests.
pub type DaemonClient = KernelClient;

/// Maximum byte size accepted for a single attached media file (20 MiB).
pub const MAX_MEDIA_BYTES: usize = 20 * 1024 * 1024;

/// Detects the MIME type of an image from its leading magic bytes.
pub fn image_type(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Static capability metadata queried once from `ride_std.wasm`.
#[derive(Debug, Clone)]
pub struct ClientMeta {
    pub efforts: Vec<String>,
    pub api_types: Vec<String>,
    pub default_api_type: String,
    pub commands: Vec<SlashCommand>,
}

#[derive(Debug, Clone)]
pub struct ReloadOutcome {
    pub models: Vec<ModelView>,
    pub summary: String,
}

fn utility_bus() -> &'static Bus {
    static UTILITY: LazyLock<Orchestrator> = LazyLock::new(|| {
        let bytes = ride_std_wasm_bytes(None).expect("ride_std.wasm must be present");
        let paths = RidePaths::default();
        let credential = ClientCredential::key(&paths).expect("this home's signing key opens");
        boot_client_orchestrator(bytes, &paths, credential, true, None)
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

fn block_slice<Ctx>(bus: &Bus, iface: &str, ctx: Ctx) -> Result<Ctx, BusError>
where
    Ctx: serde::Serialize + serde::de::DeserializeOwned,
{
    futures::executor::block_on(bus.call_slice(iface, &ctx))
}

/// One slice, through the typed export when no middleware is mounted and the
/// dynamic onion when one is. The fast path never builds JSON or a `Val` tree.
macro_rules! client_slice {
    ($client:expr, $iface:literal, $direct:path, $ctx:expr) => {{
        let client = $client;
        let ctx = $ctx;
        if client.inner.bus.has_middlewares() {
            client.inner.bus.call_slice($iface, &ctx).await
        } else {
            $direct(&client.inner.bus, ctx).await
        }
    }};
}

/// The command a submitted line names, and which side answers it.
#[derive(Debug, Clone)]
pub struct SlashAnswer {
    pub name: String,
    pub args: String,
    pub line: String,
    pub scope: Option<crate::view::CommandScope>,
}

fn answer_json(answer: &SlashAnswer) -> Value {
    let kind = match answer.name.as_str() {
        "help" => Some("help"),
        "reload" => Some("reload"),
        "exit" => Some("exit"),
        "new" => Some("new"),
        "models" => Some("models"),
        _ => answer.scope.map(|_| "daemon"),
    };
    json!({
        "name": answer.name,
        "args": answer.args,
        "line": answer.line,
        "kind": kind,
    })
}

/// Whether `input` is a command line: it opens with `/` and is one line. What
/// a client sends as a command instead of a message.
pub fn is_slash_line(input: &str) -> bool {
    let trimmed = input.trim_start();
    trimmed.starts_with('/') && !trimmed.contains('\n')
}

/// Whether `input` is a line naming a command: a command line that has not
/// reached the command's arguments yet. An empty box, a message and a command
/// already taking arguments all name none.
pub fn naming_command(input: &str) -> bool {
    is_slash_line(input)
        && !input
            .trim_start()
            .trim_start_matches('/')
            .chars()
            .any(char::is_whitespace)
}

/// The commands `input` offers: the catalog entries whose name starts with
/// the name being typed. A line that names no command offers none, so an empty
/// box and a message both offer nothing.
pub fn menu_commands<'a>(commands: &'a [SlashCommand], input: &str) -> Vec<&'a SlashCommand> {
    if !naming_command(input) {
        return Vec::new();
    }
    let prefix = input
        .trim_start()
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    commands
        .iter()
        .filter(|command| command.name.starts_with(&prefix))
        .collect()
}

/// The command a line names, and its arguments; `None` when the line is a
/// message.
pub fn parse_slash(line: &str) -> Option<(String, &str)> {
    if !is_slash_line(line) {
        return None;
    }
    let rest = line.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then(|| (name.to_lowercase(), args.trim()))
}

fn line_of(name: &str, args: &str) -> String {
    if args.is_empty() {
        format!("/{name}")
    } else {
        format!("/{name} {args}")
    }
}

/// Rows this client already projected, by their document index: a scroll or
/// a frame reads them from memory, and the stream invalidates only what moved.
#[derive(Default)]
struct PromptCache {
    doc_id: Option<u64>,
    /// Outer: cached or not. Inner: the row, or an absorbed tool result.
    slots: Vec<Option<Option<PromptView>>>,
    /// Rows this cache holds that a running turn can still move.
    live: BTreeSet<usize>,
}

impl PromptCache {
    fn get(&self, doc_id: u64, index: usize) -> Option<Option<PromptView>> {
        if self.doc_id != Some(doc_id) {
            return None;
        }
        self.slots.get(index).cloned().flatten()
    }

    /// Forgets one row: a row watch said its body moved before the stream
    /// carried the new snapshot.
    fn evict(&mut self, index: usize) {
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = None;
        }
        self.live.remove(&index);
    }

    fn put(&mut self, doc_id: u64, index: usize, view: Option<PromptView>) {
        if self.doc_id != Some(doc_id) {
            self.doc_id = Some(doc_id);
            self.slots.clear();
            self.live.clear();
        }
        if self.slots.len() <= index {
            self.slots.resize(index + 1, None);
        }
        match &view {
            Some(view) if !settled(view) => {
                self.live.insert(index);
            }
            _ => {
                self.live.remove(&index);
            }
        }
        self.slots[index] = Some(view);
    }

    /// Keeps settled history and forgets the rows a stream can still move:
    /// the tail, and any row still writing or with a call running.
    fn invalidate(&mut self, doc_id: u64, row_count: usize) {
        if self.doc_id != Some(doc_id) || self.slots.len() > row_count {
            self.doc_id = Some(doc_id);
            self.slots = vec![None; row_count];
            self.live.clear();
            return;
        }
        // A growing conversation appends at the tail: the old last row may
        // have just absorbed a tool result, and every row after it is new.
        let previous = self.slots.len();
        self.slots.resize(row_count, None);
        let from = if row_count > previous {
            previous.saturating_sub(1)
        } else {
            row_count.saturating_sub(1)
        };
        for slot in &mut self.slots[from.min(row_count)..] {
            *slot = None;
        }
        for index in std::mem::take(&mut self.live) {
            if index < row_count {
                self.slots[index] = None;
            }
        }
    }
}

fn settled(view: &PromptView) -> bool {
    view.status != PromptStatus::Streaming
        && view
            .parts
            .iter()
            .all(|part| !matches!(part, ChatPart::Tool(tool) if tool.status == ToolStatus::Running))
}

#[derive(Clone)]
enum ReplicaSource {
    Live { bus: Bus, agent_id: String },
    Fixture { rows: Vec<PromptView> },
}

/// A move in the conversation a screen draws: which rows moved, or the live
/// state beside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationMove {
    Rows {
        row_count: usize,
        writing_id: Option<String>,
    },
    State,
}

/// Lightweight handle to a conversation's Loro CRDT `Replica` living inside
/// `ride_std.wasm`, supporting $O(1)$ lazy viewport projection via
/// [`ReplicaHandle::prompt_at`].
#[derive(Clone)]
pub struct ReplicaHandle {
    source: ReplicaSource,
    doc_id: u64,
    cache: Arc<Mutex<PromptCache>>,
    row_count: usize,
    writing_id: Option<String>,
    state: Option<AgentState>,
    inbox: Vec<MessageDraft>,
}

impl ReplicaHandle {
    /// A conversation held in memory, for screens and their tests: the rows
    /// are already projected, so nothing has to be asked of the Wasm module.
    pub fn fixture_of(
        rows: Vec<PromptView>,
        state: Option<AgentState>,
        inbox: Vec<MessageDraft>,
    ) -> Self {
        Self {
            doc_id: 0,
            cache: Arc::default(),
            row_count: rows.len(),
            writing_id: None,
            state,
            inbox,
            source: ReplicaSource::Fixture { rows },
        }
    }

    /// Updates the run state of an in-memory fixture.
    pub fn set_fixture_state(&mut self, state: Option<AgentState>) {
        if matches!(self.source, ReplicaSource::Fixture { .. }) {
            self.state = state;
        }
    }

    pub fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn row_len(&self) -> usize {
        self.row_count
    }

    pub fn started(&self) -> bool {
        self.row_count > 0
    }

    pub fn writing_id(&self) -> Option<&str> {
        self.writing_id.as_deref()
    }

    pub fn state(&self) -> Option<&AgentState> {
        self.state.as_ref()
    }

    pub fn state_label(&self) -> Option<&'static str> {
        self.state.as_ref().map(state_label)
    }

    pub fn is_busy(&self) -> bool {
        self.state.as_ref().is_some_and(is_busy)
    }

    pub fn interrupted(&self) -> bool {
        matches!(self.state, Some(AgentState::Interrupted))
    }

    pub fn failed(&self) -> Option<&str> {
        match &self.state {
            Some(AgentState::Failed(message)) => Some(message),
            _ => None,
        }
    }

    pub fn inbox(&self) -> &[MessageDraft] {
        &self.inbox
    }

    /// The agent this handle speaks for, when it is a live conversation.
    pub fn agent_id(&self) -> Option<&str> {
        match &self.source {
            ReplicaSource::Live { agent_id, .. } => Some(agent_id),
            ReplicaSource::Fixture { .. } => None,
        }
    }

    /// The projected row at `index`: from this client's cache when it holds
    /// the document, and from `ride_std.wasm` once otherwise.
    pub fn prompt_at(&self, index: usize) -> Option<PromptView> {
        match &self.source {
            ReplicaSource::Fixture { rows } => rows.get(index).cloned(),
            ReplicaSource::Live { bus, agent_id } => {
                if let Some(cached) = self
                    .cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(self.doc_id, index)
                {
                    return cached;
                }
                let view = fetch_prompt(bus, agent_id, index);
                self.cache.lock().unwrap_or_else(|e| e.into_inner()).put(
                    self.doc_id,
                    index,
                    view.clone(),
                );
                view
            }
        }
    }
}

fn fetch_prompt(bus: &Bus, agent_id: &str, index: usize) -> Option<PromptView> {
    let ctx = ChatContext {
        state: Vec::new(),
        action: ChatAction::PromptAt(PromptQuery {
            agent_id: agent_id.to_string(),
            index: index as u64,
        }),
        output: None,
    };
    let context = if bus.has_middlewares() {
        block_slice(bus, "ride:std/chat@0.1.0", ctx)
    } else {
        futures::executor::block_on(crate::std_bindings::call_chat(bus, ctx))
    }
    .ok()?;
    match context.output {
        Some(ChatOutput::Prompt(prompt)) => prompt,
        _ => None,
    }
}

/// The label a state reads as.
pub fn state_label(state: &AgentState) -> &'static str {
    match state {
        AgentState::Idle => "idle",
        AgentState::Answering => "answering",
        AgentState::Compacting => "compacting",
        AgentState::Interrupted => "interrupted",
        AgentState::Failed(_) => "failed",
    }
}

/// Whether a state is a run in flight.
pub fn is_busy(state: &AgentState) -> bool {
    matches!(state, AgentState::Answering | AgentState::Compacting)
}

impl AgentView {
    pub fn is_busy(&self) -> bool {
        is_busy(&self.state)
    }

    pub fn state_label(&self) -> &'static str {
        state_label(&self.state)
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

    pub fn time_label(&self) -> String {
        time_label(&self.seen_at)
    }

    pub fn usage_parts(&self) -> Vec<String> {
        usage_parts(&self.usage)
    }

    pub fn context_label(&self) -> Option<String> {
        context_label(&self.usage)
    }

    pub fn status_label(&self) -> String {
        status_label(&self.usage)
    }
}

/// How a moment reads: the hour for today, the date and hour otherwise.
pub fn time_label(at: &str) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(at) else {
        return String::new();
    };
    let at = at.with_timezone(&chrono::Utc);
    if at.date_naive() == chrono::Utc::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%m-%d %H:%M").to_string()
    }
}

fn count(sign: &str, n: u64) -> Option<String> {
    (n > 0).then(|| format!("{sign}{}", KernelClient::token_count(n)))
}

fn usage_parts(usage: &crate::view::TokenMeter) -> Vec<String> {
    let mut parts: Vec<String> = [
        count("↑", usage.input_tokens),
        count("↓", usage.output_tokens),
        count("R", usage.cache_read_tokens),
    ]
    .into_iter()
    .flatten()
    .collect();
    let prompt = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
    if usage.cache_read_tokens > 0 && prompt > 0 {
        parts.push(format!(
            "CH{:.1}%",
            usage.cache_read_tokens as f64 * 100.0 / prompt as f64
        ));
    }
    parts
}

fn context_label(usage: &crate::view::TokenMeter) -> Option<String> {
    (usage.context_tokens > 0).then(|| match usage.context_window.filter(|&w| w > 0) {
        Some(window) => format!(
            "{}/{}",
            KernelClient::token_count(usage.context_tokens),
            KernelClient::token_count(window.into())
        ),
        None => KernelClient::token_count(usage.context_tokens),
    })
}

fn status_label(usage: &crate::view::TokenMeter) -> String {
    let spent = usage_parts(usage).join(" ");
    match context_label(usage) {
        Some(context) if spent.is_empty() => context,
        Some(context) => format!("{spent} · {context}"),
        None => spent,
    }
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
    prompt_caches: Arc<Mutex<HashMap<String, Arc<Mutex<PromptCache>>>>>,
    moves: Mutex<Option<mpsc::UnboundedReceiver<ConversationMove>>>,
    _watch_abort: AbortGuard,
}

struct AbortGuard(tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Host proxy to a dedicated `ride_std.wasm` (`ModuleTarget::Client`) instance.
#[derive(Clone)]
pub struct KernelClient {
    inner: Arc<ClientInner>,
}

impl KernelClient {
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
        let base_url = base_url.into();
        let home = paths.root().to_string_lossy().into_owned();
        Self::boot(
            Some(paths.root()),
            json!({
                "mode": "files",
                "url": base_url,
                "home": home,
            }),
        )
    }

    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::boot(
            None,
            json!({
                "mode": "token",
                "url": base_url.into(),
                "token": token.into(),
            }),
        )
    }

    fn boot(home_hint: Option<&Path>, init: Value) -> Self {
        let wasm_bytes =
            ride_std_wasm_bytes(home_hint).expect("ride_std.wasm must be built and present");
        let paths = home_hint.map(RidePaths::new).unwrap_or_default();
        let credential = match init["mode"].as_str() {
            Some("token") => {
                ClientCredential::Token(init["token"].as_str().unwrap_or_default().into())
            }
            _ => ClientCredential::key(&paths).expect("this home's signing key opens"),
        };
        let orchestrator = boot_client_orchestrator(
            wasm_bytes,
            &paths,
            credential,
            init["mode"] != "token",
            init["url"].as_str().map(str::to_string),
        )
        .expect("ride_std.wasm client orchestrator boots");
        let bus = orchestrator.bus();

        let mode = match init["mode"].as_str().unwrap_or_default() {
            "connect" => InitMode::Connect,
            "token" => InitMode::Token,
            _ => InitMode::Files,
        };
        let session_ctx = SessionContext {
            state: Vec::new(),
            action: SessionAction::Init(ClientInit {
                mode,
                url: init["url"].as_str().map(str::to_string),
            }),
            output: None,
        };
        let session = if bus.has_middlewares() {
            block_slice(&bus, "ride:std/session@0.1.0", session_ctx)
        } else {
            futures::executor::block_on(crate::std_bindings::call_session(&bus, session_ctx))
        }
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
        let prompt_caches: Arc<Mutex<HashMap<String, Arc<Mutex<PromptCache>>>>> = Arc::default();
        let watch_caches = Arc::clone(&prompt_caches);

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
                            let handle = snapshot.map(|s| {
                                let cache = watch_caches
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .entry(s.agent_id.clone())
                                    .or_default()
                                    .clone();
                                cache
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .invalidate(s.doc_id, s.row_count as usize);
                                ReplicaHandle {
                                    source: ReplicaSource::Live {
                                        bus: watch_bus.clone(),
                                        agent_id: s.agent_id,
                                    },
                                    doc_id: s.doc_id,
                                    cache,
                                    row_count: s.row_count as usize,
                                    writing_id: s.writing_id,
                                    state: s.state,
                                    inbox: s.inbox,
                                }
                            });
                            if let Some(handle) = &handle {
                                let current = (
                                    handle.row_count,
                                    handle.writing_id.clone(),
                                    handle.state.clone(),
                                );
                                let rows_moved =
                                    previous.as_ref().is_none_or(|(rows, writing, _)| {
                                        *rows != current.0 || *writing != current.1
                                    });
                                let state_moved = previous
                                    .as_ref()
                                    .is_none_or(|(_, _, state)| *state != current.2);
                                if rows_moved || current.1.is_some() {
                                    let _ = moves_tx.send(ConversationMove::Rows {
                                        row_count: current.0,
                                        writing_id: current.1.clone(),
                                    });
                                }
                                if state_moved || (!rows_moved && current.1.is_none()) {
                                    let _ = moves_tx.send(ConversationMove::State);
                                }
                                previous = Some(current);
                            }
                            let _ = history_tx.send(handle);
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
            moves: Mutex::new(Some(moves_rx)),
            _watch_abort: AbortGuard(abort),
        });
        *ACTIVE_CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&inner));
        Self { inner }
    }

    // ---- Static metadata & Auth Helpers (Executed inside ride_std.wasm) ----

    pub fn meta() -> &'static ClientMeta {
        static META: OnceLock<ClientMeta> = OnceLock::new();
        META.get_or_init(|| {
            let context = match Self::active() {
                Some(client) => futures::executor::block_on(client.settings(SettingsAction::Meta)),
                None => block_slice(
                    utility_bus(),
                    "ride:std/settings@0.1.0",
                    SettingsContext {
                        state: Vec::new(),
                        action: SettingsAction::Meta,
                        output: None,
                    },
                ),
            }
            .expect("client.meta succeeds");
            match context.output {
                Some(SettingsOutput::Meta(meta)) => ClientMeta {
                    efforts: meta.efforts,
                    api_types: meta.api_types,
                    default_api_type: meta.default_api_type,
                    commands: meta.commands,
                },
                _ => ClientMeta {
                    efforts: Vec::new(),
                    api_types: Vec::new(),
                    default_api_type: String::new(),
                    commands: Vec::new(),
                },
            }
        })
    }

    /// The slash catalog, filtered by the name typed so far in `input`: what
    /// the menu offers while a command is being named. A line that names no
    /// command offers none, so an empty box opens no menu.
    pub fn menu_matching(input: &str) -> (String, Vec<SlashCommand>) {
        let items: Vec<SlashCommand> = menu_commands(&Self::meta().commands, input)
            .into_iter()
            .cloned()
            .collect();
        let raw = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
        (raw, items)
    }

    /// The command a submitted line names, its arguments and which side
    /// answers it. `None` when the line is not a command line.
    pub fn resolve_slash(line: &str, selected: usize) -> Option<(String, SlashAnswer)> {
        let (name, args) = parse_slash(line)?;
        let commands = &Self::meta().commands;
        let matched = commands
            .iter()
            .find(|command| command.name == name)
            .or_else(|| {
                commands
                    .iter()
                    .filter(|command| command.name.starts_with(&name))
                    .nth(selected)
            });
        let (name, scope) = match matched {
            Some(command) => (command.name.clone(), Some(command.scope)),
            None => (name, None),
        };
        let answer = SlashAnswer {
            line: line_of(&name, args),
            name,
            args: args.to_string(),
            scope,
        };
        Some((
            serde_json::to_string(&answer_json(&answer)).unwrap_or_default(),
            answer,
        ))
    }

    pub fn config_issues(raw_config: &str) -> Result<String, BusError> {
        let action = SettingsAction::ConfigIssues(raw_config.to_string());
        let context = match Self::active() {
            Some(client) => futures::executor::block_on(client.settings(action))?,
            None => block_slice(
                utility_bus(),
                "ride:std/settings@0.1.0",
                SettingsContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            )?,
        };
        match context.output {
            Some(SettingsOutput::Issues(issues)) => {
                serde_json::to_string(&issues).map_err(|err| BusError::internal(err.to_string()))
            }
            _ => Err(BusError::internal(
                "client.config_issues returned no issues",
            )),
        }
    }

    pub fn is_safe_relative(path: &str) -> bool {
        let relative = path.trim().replace('\\', "/");
        !relative.is_empty()
            && !relative.starts_with('/')
            && !relative.contains('\0')
            && relative
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(':'))
    }

    pub fn token_count(n: u64) -> String {
        let (unit, suffix) = match n {
            1_000_000.. => (1_000_000, "M"),
            1000.. => (1000, "k"),
            _ => return n.to_string(),
        };
        match (n % unit) / (unit / 10) {
            0 => format!("{}{suffix}", n / unit),
            frac => format!("{}.{frac}{suffix}", n / unit),
        }
    }

    pub fn content_path(bytes: &[u8]) -> String {
        let hash = Sha256::digest(bytes);
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        let extension = match image_type(bytes) {
            Some("image/png") => "png",
            Some("image/jpeg") => "jpg",
            Some("image/webp") => "webp",
            Some("image/gif") => "gif",
            _ => "bin",
        };
        format!("images/{hex}.{extension}")
    }

    pub async fn probe(url: &str, token: Option<&str>) -> Result<(), BusError> {
        let paths = RidePaths::default();
        let mut target = url.trim_end_matches('/').to_string();
        let credential = match token {
            Some(token) => ClientCredential::Token(token.into()),
            None => {
                if crate::host::is_loopback(url)
                    && let Ok(resolved) = Daemon::embedded_in(&paths).await
                {
                    target = resolved;
                }
                ClientCredential::key(&paths)
                    .map_err(|err| BusError::new("auth", err.to_string()))?
            }
        };
        let session = credential
            .token()
            .map_err(|err| BusError::new("auth", err.to_string()))?;
        let resp = reqwest::Client::new()
            .get(format!("{target}/api/models/events"))
            .header("cookie", format!("{SESSION_COOKIE}={session}"))
            .send()
            .await
            .map_err(|err| BusError::new("transport", err.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(BusError::new("http", format!("daemon answered {status}"))
                .with_status(status.as_u16()))
        }
    }

    pub async fn login(url: &str, secret: &str) -> Result<String, BusError> {
        #[derive(Deserialize)]
        struct Challenge {
            nonce: String,
            stretch: Stretch,
        }
        #[derive(Deserialize)]
        struct Issued {
            token: String,
        }
        let base = url.trim_end_matches('/');
        let client = reqwest::Client::new();
        let challenge: Challenge = client
            .post(format!("{base}/api/auth/challenge"))
            .json(&json!({}))
            .send()
            .await
            .map_err(|err| BusError::new("transport", err.to_string()))?
            .error_for_status()
            .map_err(|err| BusError::new("http", err.to_string()))?
            .json()
            .await
            .map_err(|err| BusError::new("json", err.to_string()))?;
        let key = challenge
            .stretch
            .key(secret)
            .map_err(|err| BusError::new("auth", err.to_string()))?;
        let nonce = challenge.nonce;
        let answer = json!({
            "nonce": nonce,
            "proof": proof(&key, &nonce),
        });
        let issued: Issued = client
            .post(format!("{base}/api/auth/token"))
            .json(&answer)
            .send()
            .await
            .map_err(|err| BusError::new("transport", err.to_string()))?
            .error_for_status()
            .map_err(|err| BusError::new("http", err.to_string()))?
            .json()
            .await
            .map_err(|err| BusError::new("json", err.to_string()))?;
        Ok(issued.token)
    }

    pub fn stored_token(home: &Path, url: &str) -> Option<String> {
        crate::auth::stored_token(home, url)
    }

    pub fn remember_token(home: &Path, url: &str, token: &str) -> Result<(), BusError> {
        crate::auth::remember_token(home, url, token)
            .map_err(|err| BusError::new("store", err.to_string()))
    }

    pub fn token_new(home: &Path) -> Result<(), BusError> {
        TokenIssuer::new(&RidePaths::new(home).jwt_key())
            .map(drop)
            .map_err(|err| BusError::new("auth", err.to_string()))
    }

    pub fn token_issue(home: &Path, ttl_secs: u64) -> Result<String, BusError> {
        TokenIssuer::load(&RidePaths::new(home).jwt_key())
            .and_then(|issuer| issuer.issue_access(std::time::Duration::from_secs(ttl_secs)))
            .map_err(|err| BusError::new("auth", err.to_string()))
    }

    // ---- Instance State & Streams ----

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    fn active() -> Option<Self> {
        active_client()
    }

    async fn session(&self, action: SessionAction) -> Result<SessionContext, BusError> {
        client_slice!(
            self,
            "ride:std/session@0.1.0",
            crate::std_bindings::call_session,
            SessionContext {
                state: Vec::new(),
                action,
                output: None,
            }
        )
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

    // ---- Selection & Synchronous Viewport Queries ----

    pub fn select(&self, id: &str) {
        let _ = futures::executor::block_on(self.session(SessionAction::Select(id.to_string())));
    }

    pub fn unselect(&self) {
        let _ = futures::executor::block_on(self.session(SessionAction::Unselect));
    }

    pub fn prompt_at(&self, agent_id: &str, index: usize) -> Option<PromptView> {
        let cache = self
            .inner
            .prompt_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned();
        let Some(cache) = cache else {
            return self.fetch_prompt_at(agent_id, index);
        };
        let cached = {
            let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .doc_id
                .and_then(|doc_id| cache.get(doc_id, index).map(|view| (doc_id, view)))
        };
        if let Some((_, view)) = cached {
            return view;
        }
        let view = self.fetch_prompt_at(agent_id, index);
        let doc_id = cache.lock().unwrap_or_else(|e| e.into_inner()).doc_id;
        if let Some(doc_id) = doc_id {
            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .put(doc_id, index, view.clone());
        }
        view
    }

    fn fetch_prompt_at(&self, agent_id: &str, index: usize) -> Option<PromptView> {
        futures::executor::block_on(self.chat(ChatAction::PromptAt(PromptQuery {
            agent_id: agent_id.to_string(),
            index: index as u64,
        })))
        .ok()
        .and_then(|context| match context.output {
            Some(ChatOutput::Prompt(prompt)) => prompt,
            _ => None,
        })
    }

    pub fn media_size(&self, context: &str, path: &str) -> Option<(u32, u32)> {
        let context =
            futures::executor::block_on(self.settings(SettingsAction::MediaSize(MediaRef {
                scope: context.to_string(),
                path: path.to_string(),
            })))
            .ok()?;
        match context.output {
            Some(SettingsOutput::Size(size)) => size,
            _ => None,
        }
    }

    pub fn watch_row(&self, agent_id: &str, index: usize) -> BoxStream<'static, ()> {
        let bus = self.inner.bus.clone();
        let caches = Arc::clone(&self.inner.prompt_caches);
        let agent_id = agent_id.to_string();
        let watched = agent_id.clone();
        Box::pin(async_stream::stream! {
            let Ok(mut stream) = client_watch_row(&bus, agent_id, index as u64).await else {
                return;
            };
            // The first tick only says the feed is open: the row was just
            // read when the handle was made, so it is not stale yet.
            let mut started = false;
            while let Some(()) = stream.next().await {
                if started
                    && let Some(cache) = caches
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&watched)
                    .cloned()
                {
                    cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .evict(index);
                }
                started = true;
                yield ();
            }
        })
    }

    pub async fn media_path(&self, context: &str, path: &str) -> Result<PathBuf, BusError> {
        let context = self
            .settings(SettingsAction::MediaPath(MediaRef {
                scope: context.to_string(),
                path: path.to_string(),
            }))
            .await?;
        let resolved = match context.output {
            Some(SettingsOutput::ResolvedPath(path)) => path,
            _ => String::new(),
        };
        let path = PathBuf::from(resolved);
        Ok(match path.strip_prefix("/bundle") {
            Ok(relative) if relative.as_os_str().is_empty() => self.inner.sandbox_dir.clone(),
            Ok(relative) => self.inner.sandbox_dir.join(relative),
            Err(_) => path,
        })
    }

    /// Stages one host file into `agent_id`'s media directory and answers the
    /// `asset:` URL the conversation names.
    pub async fn upload_media(&self, agent_id: &str, file: &Path) -> Result<String, BusError> {
        let context = self
            .settings(SettingsAction::UploadMedia(MediaUpload {
                scope: agent_id.to_string(),
                source_path: file.to_string_lossy().into_owned(),
            }))
            .await?;
        match context.output {
            Some(SettingsOutput::UploadedUrl(url)) => Ok(url),
            _ => Err(BusError::internal("client.upload_media returned no url")),
        }
    }

    /// Starts an agent and sends its first message: the agent exists before
    /// its pictures are staged, so every media URL names a directory the
    /// daemon already holds.
    pub async fn start_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        text: &str,
        media: &[PathBuf],
    ) -> Result<AgentView, BusError> {
        let agent = self.create_agent(name, model, effort).await?;
        let sent = self.send_chat(&agent.id, text, media).await;
        match sent {
            Ok(()) => Ok(agent),
            Err(err) => {
                let _ = self.delete_agent(&agent.id).await;
                Err(err)
            }
        }
    }

    pub async fn create_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<AgentView, BusError> {
        match self
            .agents(AgentsAction::Create(CreateAgentRequest {
                name: name.to_string(),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
            }))
            .await?
            .output
        {
            Some(AgentsOutput::Agent(agent)) => Ok(agent),
            _ => Err(BusError::internal("client.create_agent returned no agent")),
        }
    }

    async fn agents(&self, action: AgentsAction) -> Result<AgentsContext, BusError> {
        client_slice!(
            self,
            "ride:std/agents@0.1.0",
            crate::std_bindings::call_agents,
            AgentsContext {
                state: Vec::new(),
                action,
                output: None,
            }
        )
    }

    pub async fn get_agent(&self, id: &str) -> Result<AgentView, BusError> {
        match self.agents(AgentsAction::Get(id.to_string())).await?.output {
            Some(AgentsOutput::Agent(agent)) => Ok(agent),
            _ => Err(BusError::internal("client.get_agent returned no agent")),
        }
    }

    pub async fn delete_agent(&self, id: &str) -> Result<Vec<String>, BusError> {
        match self
            .agents(AgentsAction::Delete(id.to_string()))
            .await?
            .output
        {
            Some(AgentsOutput::Deleted(ids)) => Ok(ids),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn agent_self(&self, id: &str) -> Result<String, BusError> {
        match self
            .agents(AgentsAction::SelfState(id.to_string()))
            .await?
            .output
        {
            Some(AgentsOutput::SelfState(state)) => {
                serde_json::to_string(&state).map_err(|err| BusError::internal(err.to_string()))
            }
            _ => Err(BusError::internal("client.agent_self returned no state")),
        }
    }

    async fn chat(&self, action: ChatAction) -> Result<ChatContext, BusError> {
        client_slice!(
            self,
            "ride:std/chat@0.1.0",
            crate::std_bindings::call_chat,
            ChatContext {
                state: Vec::new(),
                action,
                output: None,
            }
        )
    }

    pub async fn send_chat(
        &self,
        agent_id: &str,
        text: &str,
        media: &[PathBuf],
    ) -> Result<(), BusError> {
        let mut urls = Vec::with_capacity(media.len());
        for file in media {
            let named = file.to_string_lossy();
            if named.starts_with("asset:")
                || named.starts_with("http://")
                || named.starts_with("https://")
            {
                urls.push(named.into_owned());
            } else {
                urls.push(self.upload_media(agent_id, file).await?);
            }
        }
        let draft = MessageDraft {
            text: text.to_string(),
            media: urls,
        };
        self.chat(ChatAction::Send(ChatSend {
            agent_id: agent_id.to_string(),
            draft: draft.clone(),
        }))
        .await?;
        // The send returns once the write rests in this client's copy: the
        // optimistic entry rides the stream back, so wait for it to reach the
        // replica a screen reads rather than returning before it lands.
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

    pub async fn run_slash(&self, agent_id: &str, line: &str) -> Result<(), BusError> {
        self.slash(SlashAction::Run(SlashInvocation {
            agent_id: agent_id.to_string(),
            line: line.to_string(),
        }))
        .await
        .map(drop)
    }

    async fn slash(&self, action: SlashAction) -> Result<SlashContext, BusError> {
        client_slice!(
            self,
            "ride:std/slash@0.1.0",
            crate::std_bindings::call_slash,
            SlashContext {
                state: Vec::new(),
                action,
                output: None,
            }
        )
    }

    pub async fn interrupt(&self, agent_id: &str) -> Result<(), BusError> {
        self.chat(ChatAction::Interrupt(agent_id.to_string()))
            .await
            .map(drop)
    }

    pub async fn compact(&self, agent_id: &str) -> Result<(), BusError> {
        self.chat(ChatAction::Compact(agent_id.to_string()))
            .await
            .map(drop)
    }

    pub async fn withdraw(&self, agent_id: &str) -> Result<Option<MessageDraft>, BusError> {
        match self
            .chat(ChatAction::Withdraw(agent_id.to_string()))
            .await?
            .output
        {
            Some(ChatOutput::Withdrawn(draft)) => Ok(draft),
            _ => Ok(None),
        }
    }

    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), BusError> {
        self.agents(AgentsAction::SetModel(ModelAssignment {
            agent_id: agent_id.to_string(),
            model: model.to_string(),
        }))
        .await
        .map(drop)
    }

    pub async fn set_effort(&self, agent_id: &str, effort: Option<&str>) -> Result<(), BusError> {
        self.agents(AgentsAction::SetEffort(EffortAssignment {
            agent_id: agent_id.to_string(),
            effort: effort.map(str::to_string),
        }))
        .await
        .map(drop)
    }

    async fn settings(&self, action: SettingsAction) -> Result<SettingsContext, BusError> {
        client_slice!(
            self,
            "ride:std/settings@0.1.0",
            crate::std_bindings::call_settings,
            SettingsContext {
                state: Vec::new(),
                action,
                output: None,
            }
        )
    }

    pub async fn get_config(&self) -> Result<String, BusError> {
        match self.settings(SettingsAction::GetConfig).await?.output {
            Some(SettingsOutput::Text(text)) => Ok(text),
            _ => Err(BusError::internal("client.get_config returned no config")),
        }
    }

    pub async fn save_config(&self, patch_json: &str) -> Result<Vec<ModelView>, BusError> {
        match self
            .settings(SettingsAction::SaveConfig(patch_json.to_string()))
            .await?
            .output
        {
            Some(SettingsOutput::Models(models)) => Ok(models),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn export_settings(&self) -> Result<String, BusError> {
        match self.settings(SettingsAction::ExportAll).await?.output {
            Some(SettingsOutput::Text(text)) => Ok(text),
            _ => Err(BusError::internal(
                "client.export_settings returned no settings",
            )),
        }
    }

    pub async fn import_settings(&self, raw_json: &str) -> Result<Vec<ModelView>, BusError> {
        match self
            .settings(SettingsAction::ImportAll(raw_json.to_string()))
            .await?
            .output
        {
            Some(SettingsOutput::Models(models)) => Ok(models),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn reload_config(&self) -> Result<ReloadOutcome, BusError> {
        match self.settings(SettingsAction::ReloadConfig).await?.output {
            Some(SettingsOutput::Reloaded(outcome)) => Ok(ReloadOutcome {
                models: outcome.models,
                summary: outcome.summary,
            }),
            _ => Err(BusError::internal(
                "client.reload_config returned no outcome",
            )),
        }
    }

    /// Exports agent `id`'s bundle: the slice writes it to a host path this
    /// client chose, and the bytes are read back here after the slice returns.
    pub async fn export_agent(&self, id: &str) -> Result<Vec<u8>, BusError> {
        let path = temp_path("ride-agent", "zip");
        let dest = path.to_string_lossy().into_owned();
        let context = self
            .agents(AgentsAction::ExportBundle(BundleExportRequest {
                agent_id: id.to_string(),
                dest_path: dest,
            }))
            .await?;
        let bytes = std::fs::read(&path)
            .map_err(|err| BusError::internal(format!("{}: {err}", path.display())));
        let _ = std::fs::remove_file(&path);
        match context.output {
            Some(AgentsOutput::Exported(_)) => bytes,
            _ => Err(BusError::internal("client.export_agent returned no bundle")),
        }
    }

    /// Imports a bundle: the bytes go to a host path the slice reads, and the
    /// typed summary comes back over the wire.
    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, BusError> {
        let path = temp_path("ride-bundle", "zip");
        std::fs::write(&path, &bytes)
            .map_err(|err| BusError::internal(format!("{}: {err}", path.display())))?;
        let context = self
            .agents(AgentsAction::ImportBundle(
                path.to_string_lossy().into_owned(),
            ))
            .await;
        let _ = std::fs::remove_file(&path);
        match context?.output {
            Some(AgentsOutput::Imported(summary)) => {
                serde_json::to_string(&summary).map_err(|err| BusError::internal(err.to_string()))
            }
            _ => Err(BusError::internal(
                "client.import_bundle returned no summary",
            )),
        }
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
    use super::{menu_commands, naming_command, parse_slash};
    use crate::view::{CommandScope, SlashCommand};

    fn catalog() -> Vec<SlashCommand> {
        ["help", "reload", "compact"]
            .map(|name| SlashCommand {
                name: name.to_string(),
                usage: format!("/{name}"),
                description: String::new(),
                scope: CommandScope::Local,
            })
            .to_vec()
    }

    fn offered(input: &str) -> Vec<String> {
        menu_commands(&catalog(), input)
            .into_iter()
            .map(|command| command.name.clone())
            .collect()
    }

    /// An empty box and a message name no command, so the menu they offer is
    /// empty: a menu that listed the whole catalog there was open on every
    /// screen, before a line named anything.
    #[test]
    fn a_line_that_names_no_command_offers_no_menu() {
        for line in ["", "   ", "hello", "/ ", "/help now", "hi /help", "/a\nb"] {
            assert!(
                offered(line).is_empty(),
                "{line:?} offered a menu it should not"
            );
        }
    }

    /// A line on its way to a name still offers one, from its opening `/` to
    /// the prefix typed so far.
    #[test]
    fn a_line_naming_a_command_offers_its_matches() {
        assert_eq!(offered("/"), ["help", "reload", "compact"]);
        assert_eq!(offered("/r"), ["reload"]);
        assert_eq!(offered("/HELP"), ["help"]);
        assert_eq!(offered("  /co"), ["compact"]);
    }

    /// The line a client sends, the menu it offers and the command it runs
    /// are read by one rule: a line with arguments is still a command, and
    /// still no menu.
    #[test]
    fn a_command_line_runs_its_command_once_arguments_start() {
        assert!(naming_command("/help"));
        assert!(!naming_command("/help now"));
        assert_eq!(parse_slash("/help now"), Some(("help".to_string(), "now")));
        assert_eq!(parse_slash("hello"), None);
    }
}
