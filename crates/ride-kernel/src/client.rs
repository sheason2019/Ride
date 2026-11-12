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
use crate::wasm::client::{ClientInit, WatchEvent};
use crate::wasm::{ClientCall, ClientReply, wasm_executor};
use crate::{
    AgentView, Bus, BusError, InboxLine, MenuAnswer, MenuItem, ModelView, Orchestrator,
    ResourceSnapshot, RowSlot,
};
use futures::stream::{BoxStream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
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

/// Formats a [`ResourceSnapshot`] pair into the TUI/GUI status bar summary.
pub fn resource_line(
    daemon: Option<&ResourceSnapshot>,
    client: &ResourceSnapshot,
    client_label: &str,
) -> String {
    let side = |label: &str, snap: &ResourceSnapshot| {
        let mib = snap.process_mem_bytes / (1024 * 1024);
        let cpu = snap.process_cpu_pct.max(0.0);
        format!("{label} CPU {cpu:.0}% MEM {mib}M")
    };
    if daemon.is_some_and(|d| d.pid != 0 && d.pid == std::process::id()) {
        return format!("PERFORMANCE USAGE - {}", side("DAEMON (embedded)", client));
    }
    let daemon = match daemon {
        Some(d) => side("DAEMON", d),
        None => "DAEMON CPU 0% MEM 0M".to_string(),
    };
    format!(
        "PERFORMANCE USAGE - {daemon} | {}",
        side(client_label, client)
    )
}

/// Static capability metadata queried once from `ride_std.wasm`.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientMeta {
    pub efforts: Vec<String>,
    pub api_types: Vec<String>,
    pub default_api_type: String,
    pub menu_items: Vec<MenuItem>,
    pub slash_count: usize,
}

fn utility_bus() -> &'static Bus {
    static UTILITY: LazyLock<Orchestrator> = LazyLock::new(|| {
        let bytes = ride_std_wasm_bytes(None).expect("ride_std.wasm must be present");
        let paths = RidePaths::default();
        let credential = ClientCredential::key(&paths).expect("this home's signing key opens");
        boot_client_orchestrator(bytes, &paths, credential)
            .expect("utility ride_std.wasm client boots")
    });
    static BUS: OnceLock<Bus> = OnceLock::new();
    BUS.get_or_init(|| UTILITY.bus())
}

fn block_client(bus: &Bus, call: ClientCall) -> Result<ClientReply, BusError> {
    let bus = bus.clone();
    futures::executor::block_on(async move { bus.client_call(call).await })
}

#[derive(Clone)]
enum ReplicaSource {
    Live { bus: Bus, agent_id: String },
    Fixture { doc_id: u64 },
}

/// Lightweight handle to a conversation's Loro CRDT `Replica` living inside
/// `ride_std.wasm`, supporting $O(1)$ lazy viewport slot projection via
/// [`ReplicaHandle::slot_at`].
#[derive(Clone)]
pub struct ReplicaHandle {
    source: ReplicaSource,
    doc_id: u64,
    row_count: usize,
    state_label: Option<String>,
    busy: bool,
    inbox: Vec<InboxLine>,
    live_json: String,
}

impl ReplicaHandle {
    /// Creates an in-memory Wasm Loro `Conversation` + `Replica` fixture inside
    /// `ride_std.wasm` from JSON `{ records, state, inbox }`.
    pub fn fixture(spec: Value) -> Self {
        let reply = block_client(utility_bus(), ClientCall::FixtureCreate(spec.to_string()))
            .expect("ride_std.wasm creates fixture replica");
        let ClientReply::FixtureCreate(summary) = reply else {
            panic!("ride_std.wasm returns a fixture summary");
        };
        Self {
            source: ReplicaSource::Fixture {
                doc_id: summary.doc_id,
            },
            doc_id: summary.doc_id,
            row_count: summary.row_count as usize,
            state_label: summary.state_label,
            busy: summary.busy,
            inbox: summary.inbox,
            live_json: summary.live_json,
        }
    }

    /// Updates the run status of a Wasm fixture replica.
    pub fn set_fixture_state(&mut self, state: Value) {
        let ReplicaSource::Fixture { doc_id } = self.source else {
            return;
        };
        let state = serde_json::to_string(&state).expect("state JSON encodes");
        if let Ok(ClientReply::FixtureSetState(next)) =
            block_client(utility_bus(), ClientCall::FixtureSetState(doc_id, state))
        {
            self.state_label = next.state_label;
            self.busy = next.busy;
        }
    }

    pub fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn row_len(&self) -> usize {
        self.row_count
    }

    pub fn state_label(&self) -> Option<&str> {
        self.state_label.as_deref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn inbox(&self) -> &[InboxLine] {
        &self.inbox
    }

    pub fn live_json(&self) -> &str {
        &self.live_json
    }

    /// Lazily decodes and projects a single Loro prompt index inside
    /// `ride_std.wasm` ($O(1)$ per visible row).
    pub fn slot_at(&self, index: usize) -> Option<RowSlot> {
        match &self.source {
            ReplicaSource::Live { bus, agent_id } => {
                match block_client(bus, ClientCall::SlotAt(agent_id.clone(), index as u64)).ok()? {
                    ClientReply::SlotAt(slot) => slot,
                    _ => None,
                }
            }
            ReplicaSource::Fixture { doc_id } => {
                match block_client(
                    utility_bus(),
                    ClientCall::FixtureSlotAt(*doc_id, index as u64),
                )
                .ok()?
                {
                    ClientReply::FixtureSlotAt(slot) => slot,
                    _ => None,
                }
            }
        }
    }
}

struct ClientInner {
    url: String,
    orchestrator: Orchestrator,
    bus: Bus,
    sandbox_dir: PathBuf,
    agents: watch::Receiver<Option<Vec<AgentView>>>,
    agents_raw: watch::Receiver<Option<Value>>,
    models: watch::Receiver<Option<Vec<ModelView>>>,
    models_raw: watch::Receiver<Option<Value>>,
    resources: watch::Receiver<Option<ResourceSnapshot>>,
    errors: watch::Receiver<Option<BusError>>,
    history: watch::Receiver<Option<ReplicaHandle>>,
    screens: Mutex<Option<mpsc::UnboundedReceiver<Value>>>,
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
        let orchestrator = boot_client_orchestrator(wasm_bytes, &paths, credential)
            .expect("ride_std.wasm client orchestrator boots");
        let bus = orchestrator.bus();

        let init_reply = block_client(
            &bus,
            ClientCall::Init(ClientInit {
                mode: init["mode"].as_str().unwrap_or_default().to_string(),
                url: init["url"].as_str().map(str::to_string),
                home: init["home"].as_str().map(str::to_string),
            }),
        )
        .expect("ride_std.wasm client.init succeeds");
        let ClientReply::Init(url) = init_reply else {
            panic!("ride_std.wasm client.init returns a url");
        };

        let (agents_tx, agents) = watch::channel(None);
        let (agents_raw_tx, agents_raw) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (models_raw_tx, models_raw) = watch::channel(None);
        let (resources_tx, resources) = watch::channel(None);
        let (errors_tx, errors) = watch::channel(None);
        let (history_tx, history) = watch::channel(None);
        let (screens_tx, screens_rx) = mpsc::unbounded_channel();

        let watch_bus = bus.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let Ok(mut stream) = watch_bus.client_watch().await else {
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
                        WatchEvent::Agents(snapshot) => {
                            let _ = agents_tx.send(Some(snapshot.views));
                            let raw =
                                serde_json::from_str(&snapshot.raw_json).unwrap_or(Value::Null);
                            let _ = agents_raw_tx.send(Some(raw));
                        }
                        WatchEvent::Models(snapshot) => {
                            let _ = models_tx.send(Some(snapshot.views));
                            let raw =
                                serde_json::from_str(&snapshot.raw_json).unwrap_or(Value::Null);
                            let _ = models_raw_tx.send(Some(raw));
                        }
                        WatchEvent::Resources(snapshot) => {
                            let _ = resources_tx.send(Some(snapshot));
                        }
                        WatchEvent::Errors(err) => {
                            let _ = errors_tx.send(err);
                        }
                        WatchEvent::History(summary) => {
                            let handle = summary.map(|s| ReplicaHandle {
                                source: ReplicaSource::Live {
                                    bus: watch_bus.clone(),
                                    agent_id: s.agent_id,
                                },
                                doc_id: s.doc_id,
                                row_count: s.row_count as usize,
                                state_label: s.state_label,
                                busy: s.busy,
                                inbox: s.inbox,
                                live_json: s.live_json,
                            });
                            let _ = history_tx.send(handle);
                        }
                        WatchEvent::Screen(screen) => {
                            if let Some(s) = screen.history {
                                let handle = ReplicaHandle {
                                    source: ReplicaSource::Live {
                                        bus: watch_bus.clone(),
                                        agent_id: s.agent_id,
                                    },
                                    doc_id: s.doc_id,
                                    row_count: s.row_count as usize,
                                    state_label: s.state_label,
                                    busy: s.busy,
                                    inbox: s.inbox,
                                    live_json: s.live_json,
                                };
                                let _ = history_tx.send(Some(handle));
                            }
                            let part =
                                serde_json::from_str(&screen.part_json).unwrap_or(Value::Null);
                            let _ = screens_tx.send(part);
                        }
                    }
                }
            })
            .abort_handle();

        Self {
            inner: Arc::new(ClientInner {
                url,
                orchestrator,
                bus,
                sandbox_dir: paths.bundle_sandbox("ride-std"),
                agents,
                agents_raw,
                models,
                models_raw,
                resources,
                errors,
                history,
                screens: Mutex::new(Some(screens_rx)),
                _watch_abort: AbortGuard(abort),
            }),
        }
    }

    // ---- Static metadata & Auth Helpers (Executed inside ride_std.wasm) ----

    pub fn meta() -> &'static ClientMeta {
        static META: OnceLock<ClientMeta> = OnceLock::new();
        META.get_or_init(|| {
            let reply =
                block_client(utility_bus(), ClientCall::Meta).expect("client.meta succeeds");
            let ClientReply::Meta(meta) = reply else {
                panic!("client.meta returns metadata");
            };
            ClientMeta {
                efforts: meta.efforts,
                api_types: meta.api_types,
                default_api_type: meta.default_api_type,
                menu_items: meta.menu_items,
                slash_count: meta.slash_count as usize,
            }
        })
    }

    pub fn menu_matching(input: &str) -> (String, Vec<MenuItem>) {
        let Ok(ClientReply::MenuMatching(matches)) =
            block_client(utility_bus(), ClientCall::MenuMatching(input.to_string()))
        else {
            return ("[]".into(), Vec::new());
        };
        (matches.raw_json, matches.items)
    }

    pub fn resolve_slash(line: &str, selected: usize) -> Option<(String, MenuAnswer)> {
        let reply = block_client(
            utility_bus(),
            ClientCall::ResolveSlash(line.to_string(), selected as u64),
        )
        .ok()?;
        let ClientReply::ResolveSlash(resolution) = reply else {
            return None;
        };
        resolution.map(|r| (r.raw_json, r.answer))
    }

    pub fn config_issues(raw_config: &str) -> Result<String, BusError> {
        match block_client(
            utility_bus(),
            ClientCall::ConfigIssues(raw_config.to_string()),
        )? {
            ClientReply::ConfigIssues(issues) => Ok(issues),
            _ => Err(BusError::internal(
                "client.config_issues returned no issues",
            )),
        }
    }

    pub fn is_safe_relative(path: &str) -> bool {
        matches!(
            block_client(utility_bus(), ClientCall::IsSafeRelative(path.to_string())),
            Ok(ClientReply::IsSafeRelative(true))
        )
    }

    pub fn token_count(n: u64) -> String {
        match block_client(utility_bus(), ClientCall::TokenCount(n)) {
            Ok(ClientReply::TokenCount(text)) => text,
            _ => n.to_string(),
        }
    }

    pub fn content_path(bytes: &[u8]) -> String {
        match block_client(utility_bus(), ClientCall::ContentPath(bytes.to_vec())) {
            Ok(ClientReply::ContentPath(path)) => path,
            _ => String::new(),
        }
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

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<AgentView>>> {
        self.inner.agents.clone()
    }

    pub fn agent_list_raw(&self) -> watch::Receiver<Option<Value>> {
        self.inner.agents_raw.clone()
    }

    pub fn models(&self) -> watch::Receiver<Option<Vec<ModelView>>> {
        self.inner.models.clone()
    }

    pub fn models_raw(&self) -> watch::Receiver<Option<Value>> {
        self.inner.models_raw.clone()
    }

    pub fn resources(&self) -> watch::Receiver<Option<ResourceSnapshot>> {
        self.inner.resources.clone()
    }

    pub fn errors(&self) -> watch::Receiver<Option<BusError>> {
        self.inner.errors.clone()
    }

    pub fn history(&self) -> watch::Receiver<Option<ReplicaHandle>> {
        self.inner.history.clone()
    }

    pub fn take_screens(&self) -> Option<mpsc::UnboundedReceiver<Value>> {
        self.inner
            .screens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    // ---- Selection & Synchronous Viewport Queries ----

    pub fn select(&self, id: &str) {
        let _ = block_client(&self.inner.bus, ClientCall::Select(id.to_string()));
    }

    pub fn unselect(&self) {
        let _ = block_client(&self.inner.bus, ClientCall::Unselect);
    }

    pub fn rescreen(&self, id: &str) {
        let _ = block_client(&self.inner.bus, ClientCall::Rescreen(id.to_string()));
    }

    pub fn refresh_pending(&self, id: &str) {
        let _ = block_client(&self.inner.bus, ClientCall::RefreshPending(id.to_string()));
    }

    pub fn slot_at(&self, agent_id: &str, index: usize) -> Option<RowSlot> {
        match block_client(
            &self.inner.bus,
            ClientCall::SlotAt(agent_id.to_string(), index as u64),
        )
        .ok()?
        {
            ClientReply::SlotAt(slot) => slot,
            _ => None,
        }
    }

    pub fn media_size(&self, context: &str, path: &str) -> Option<(u32, u32)> {
        match block_client(
            &self.inner.bus,
            ClientCall::MediaSize(context.to_string(), path.to_string()),
        )
        .ok()?
        {
            ClientReply::MediaSize(size) => size,
            _ => None,
        }
    }

    pub fn watch_row(&self, agent_id: &str, index: usize) -> BoxStream<'static, ()> {
        let bus = self.inner.bus.clone();
        let agent_id = agent_id.to_string();
        Box::pin(async_stream::stream! {
            let Ok(mut stream) = bus.client_watch_row(agent_id, index as u64).await else {
                return;
            };
            while let Some(()) = stream.next().await {
                yield ();
            }
        })
    }

    pub fn agents_stream(&self) -> BoxStream<'static, Result<Value, BusError>> {
        let bus = self.inner.bus.clone();
        Box::pin(async_stream::stream! {
            let mut stream = match bus.client_agents().await {
                Ok(s) => s,
                Err(e) => {
                    yield Err(e);
                    return;
                }
            };
            while let Some(item) = stream.next().await {
                match item {
                    Ok(text) => yield serde_json::from_str::<Value>(&text)
                        .map_err(|e| BusError::invalid(e.to_string())),
                    Err(e) => yield Err(e),
                }
            }
        })
    }

    pub fn prompts_stream(&self, agent_id: &str) -> BoxStream<'static, Result<Value, BusError>> {
        let bus = self.inner.bus.clone();
        let agent_id = agent_id.to_string();
        Box::pin(async_stream::stream! {
            let mut stream = match bus.client_prompts(agent_id).await {
                Ok(s) => s,
                Err(e) => {
                    yield Err(e);
                    return;
                }
            };
            while let Some(item) = stream.next().await {
                match item {
                    Ok(text) => yield serde_json::from_str::<Value>(&text)
                        .map_err(|e| BusError::invalid(e.to_string())),
                    Err(e) => yield Err(e),
                }
            }
        })
    }

    // ---- Async Commands & Binary Transfers ----

    pub async fn command(&self, cmd: Value) -> Result<String, BusError> {
        match self
            .inner
            .bus
            .client_call(ClientCall::Command(cmd.to_string()))
            .await?
        {
            ClientReply::Command(text) => Ok(text),
            _ => Err(BusError::internal("client.command returned no text")),
        }
    }

    pub async fn command_json(&self, cmd: Value) -> Result<Value, BusError> {
        let text = self.command(cmd).await?;
        serde_json::from_str(&text).map_err(|e| BusError::invalid(e.to_string()))
    }

    pub async fn media_path(&self, context: &str, path: &str) -> Result<PathBuf, BusError> {
        let reply = self
            .inner
            .bus
            .client_call(ClientCall::MediaPath(context.to_string(), path.to_string()))
            .await?;
        let ClientReply::MediaPath(s) = reply else {
            return Err(BusError::internal("client.media_path returned no path"));
        };
        let path = PathBuf::from(s);
        Ok(match path.strip_prefix("/bundle") {
            Ok(relative) if relative.as_os_str().is_empty() => self.inner.sandbox_dir.clone(),
            Ok(relative) => self.inner.sandbox_dir.join(relative),
            Err(_) => path,
        })
    }

    pub async fn media_read(&self, context: &str, path: &str) -> Result<Vec<u8>, BusError> {
        match self
            .inner
            .bus
            .client_call(ClientCall::MediaRead(context.to_string(), path.to_string()))
            .await?
        {
            ClientReply::MediaRead(bytes) => Ok(bytes),
            _ => Err(BusError::internal("client.media_read returned no bytes")),
        }
    }

    pub async fn export_agent(&self, id: &str) -> Result<Vec<u8>, BusError> {
        match self
            .inner
            .bus
            .client_call(ClientCall::ExportAgent(id.to_string()))
            .await?
        {
            ClientReply::ExportAgent(bytes) => Ok(bytes),
            _ => Err(BusError::internal("client.export_agent returned no bytes")),
        }
    }

    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, BusError> {
        match self
            .inner
            .bus
            .client_call(ClientCall::ImportBundle(bytes))
            .await?
        {
            ClientReply::ImportBundle(text) => Ok(text),
            _ => Err(BusError::internal("client.import_bundle returned no text")),
        }
    }

    pub async fn prompts_apply(&self, agent_id: &str, update: &str) -> Result<(), BusError> {
        self.inner
            .bus
            .client_call(ClientCall::PromptsApply(
                agent_id.to_string(),
                update.to_string(),
            ))
            .await
            .map(drop)
    }
}
