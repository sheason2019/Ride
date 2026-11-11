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
use crate::wasm::wasm_executor;
use crate::{
    AgentView, Bus, BusError, Frame, InboxLine, MenuAnswer, MenuItem, ModelView, NarratorView,
    Orchestrator, ResourceSnapshot, RowSlot,
};
use futures::stream::{BoxStream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use tokio::sync::{broadcast, mpsc, watch};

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

fn block_call(bus: &Bus, topic: &str, frame: Frame) -> Result<Frame, BusError> {
    let bus = bus.clone();
    let topic = topic.to_string();
    futures::executor::block_on(async move { bus.call(&topic, frame).await })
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

#[derive(Deserialize)]
struct HistorySummaryWire {
    agent_id: String,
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
        let frame = Frame::json("client.fixture.create", &spec).expect("fixture JSON encodes");
        let out = block_call(utility_bus(), "client.fixture.create", frame)
            .expect("ride_std.wasm creates fixture replica");
        let summary: HistorySummaryWire = out.decode().expect("fixture summary decodes");
        Self {
            source: ReplicaSource::Fixture {
                doc_id: summary.doc_id,
            },
            doc_id: summary.doc_id,
            row_count: summary.row_count,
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
        let req = Frame::json(
            "client.fixture.set_state",
            &json!({ "doc_id": doc_id, "state": state }),
        )
        .expect("state JSON encodes");
        if let Ok(out) = block_call(utility_bus(), "client.fixture.set_state", req)
            && let Ok(val) = out.decode::<Value>()
        {
            self.state_label = val["state_label"].as_str().map(str::to_string);
            self.busy = val["busy"].as_bool().unwrap_or(false);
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
                let req = Frame::json(
                    "client.slot_at",
                    &json!({ "agent_id": agent_id, "index": index }),
                )
                .ok()?;
                let out = block_call(bus, "client.slot_at", req).ok()?;
                out.decode::<Option<RowSlot>>().ok().flatten()
            }
            ReplicaSource::Fixture { doc_id } => {
                let req = Frame::json(
                    "client.fixture.slot_at",
                    &json!({ "doc_id": doc_id, "index": index }),
                )
                .ok()?;
                let out = block_call(utility_bus(), "client.fixture.slot_at", req).ok()?;
                out.decode::<Option<RowSlot>>().ok().flatten()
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
    stories_raw: watch::Receiver<Option<Value>>,
    narrators: watch::Receiver<Option<Vec<NarratorView>>>,
    narrators_raw: watch::Receiver<Option<Value>>,
    models: watch::Receiver<Option<Vec<ModelView>>>,
    models_raw: watch::Receiver<Option<Value>>,
    resources: watch::Receiver<Option<ResourceSnapshot>>,
    errors: watch::Receiver<Option<BusError>>,
    history: watch::Receiver<Option<ReplicaHandle>>,
    screens: Mutex<Option<mpsc::UnboundedReceiver<Value>>>,
    link_tx: broadcast::Sender<Frame>,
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

        let mut guest_init = init.clone();
        if let Some(object) = guest_init.as_object_mut() {
            object.remove("token");
        }
        let init_frame = Frame::json("client.init", &guest_init).expect("client.init JSON encodes");
        let init_reply = block_call(&bus, "client.init", init_frame)
            .expect("ride_std.wasm client.init succeeds");
        let init_val: Value = init_reply.decode().unwrap_or_else(|_| json!({}));
        let url = init_val["url"].as_str().unwrap_or_default().to_string();

        let (agents_tx, agents) = watch::channel(None);
        let (agents_raw_tx, agents_raw) = watch::channel(None);
        let (stories_raw_tx, stories_raw) = watch::channel(None);
        let (narrators_tx, narrators) = watch::channel(None);
        let (narrators_raw_tx, narrators_raw) = watch::channel(None);
        let (models_tx, models) = watch::channel(None);
        let (models_raw_tx, models_raw) = watch::channel(None);
        let (resources_tx, resources) = watch::channel(None);
        let (errors_tx, errors) = watch::channel(None);
        let (history_tx, history) = watch::channel(None);
        let (screens_tx, screens_rx) = mpsc::unbounded_channel();
        let (link_tx, _) = broadcast::channel(64);

        let watch_bus = bus.clone();
        let link_out = link_tx.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let Ok(mut stream) = watch_bus.open("client.watch", Frame::empty()).await else {
                    return;
                };
                while let Some(item) = stream.next().await {
                    let frame = match item {
                        Ok(frame) => frame,
                        Err(err) => {
                            let _ = errors_tx.send(Some(err));
                            break;
                        }
                    };
                    match frame.head.as_str() {
                        "agents" => {
                            if let Ok(val) = frame.decode::<Value>() {
                                if let Ok(views) =
                                    serde_json::from_value::<Vec<AgentView>>(val["views"].clone())
                                {
                                    let _ = agents_tx.send(Some(views));
                                }
                                let _ = agents_raw_tx.send(Some(val["raw"].clone()));
                            }
                        }
                        "stories" => {
                            if let Ok(val) = frame.decode::<Value>() {
                                let _ = stories_raw_tx.send(Some(val));
                            }
                        }
                        "narrators" => {
                            if let Ok(val) = frame.decode::<Value>() {
                                if let Ok(views) = serde_json::from_value::<Vec<NarratorView>>(
                                    val["views"].clone(),
                                ) {
                                    let _ = narrators_tx.send(Some(views));
                                }
                                let _ = narrators_raw_tx.send(Some(val["raw"].clone()));
                            }
                        }
                        "models" => {
                            if let Ok(val) = frame.decode::<Value>() {
                                if let Ok(views) =
                                    serde_json::from_value::<Vec<ModelView>>(val["views"].clone())
                                {
                                    let _ = models_tx.send(Some(views));
                                }
                                let _ = models_raw_tx.send(Some(val["raw"].clone()));
                            }
                        }
                        "resources" => {
                            if let Ok(snap) = frame.decode::<ResourceSnapshot>() {
                                let _ = resources_tx.send(Some(snap));
                            }
                        }
                        "errors" => {
                            if let Ok(err) = frame.decode::<Option<BusError>>() {
                                let _ = errors_tx.send(err);
                            }
                        }
                        "history" => {
                            if let Ok(summary) = frame.decode::<Option<HistorySummaryWire>>() {
                                let handle = summary.map(|s| ReplicaHandle {
                                    source: ReplicaSource::Live {
                                        bus: watch_bus.clone(),
                                        agent_id: s.agent_id,
                                    },
                                    doc_id: s.doc_id,
                                    row_count: s.row_count,
                                    state_label: s.state_label,
                                    busy: s.busy,
                                    inbox: s.inbox,
                                    live_json: s.live_json,
                                });
                                let _ = history_tx.send(handle);
                            }
                        }
                        "screen" => {
                            if let Ok(val) = frame.decode::<Value>() {
                                if let Ok(Some(s)) =
                                    serde_json::from_value::<Option<HistorySummaryWire>>(
                                        val["history"].clone(),
                                    )
                                {
                                    let handle = ReplicaHandle {
                                        source: ReplicaSource::Live {
                                            bus: watch_bus.clone(),
                                            agent_id: s.agent_id,
                                        },
                                        doc_id: s.doc_id,
                                        row_count: s.row_count,
                                        state_label: s.state_label,
                                        busy: s.busy,
                                        inbox: s.inbox,
                                        live_json: s.live_json,
                                    };
                                    let _ = history_tx.send(Some(handle));
                                }
                                let _ = screens_tx.send(val["part"].clone());
                            }
                        }
                        "link" => {
                            if let Ok(lf) = frame.decode::<Frame>() {
                                let _ = link_out.send(lf);
                            }
                        }
                        _ => {}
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
                stories_raw,
                narrators,
                narrators_raw,
                models,
                models_raw,
                resources,
                errors,
                history,
                screens: Mutex::new(Some(screens_rx)),
                link_tx,
                _watch_abort: AbortGuard(abort),
            }),
        }
    }

    // ---- Static Capability & Auth Helpers (Executed inside ride_std.wasm) ----

    pub fn meta() -> &'static ClientMeta {
        static META: OnceLock<ClientMeta> = OnceLock::new();
        META.get_or_init(|| {
            let out = block_call(utility_bus(), "client.meta", Frame::empty())
                .expect("client.meta succeeds");
            out.decode().expect("ClientMeta decodes")
        })
    }

    pub fn menu_matching(input: &str) -> (String, Vec<MenuItem>) {
        #[derive(Deserialize)]
        struct Resp {
            raw_json: String,
            items: Vec<MenuItem>,
        }
        let Ok(out) = block_call(
            utility_bus(),
            "client.menu_matching",
            Frame::new(input, Vec::new()),
        ) else {
            return ("[]".into(), Vec::new());
        };
        out.decode::<Resp>()
            .map(|r| (r.raw_json, r.items))
            .unwrap_or_else(|_| ("[]".into(), Vec::new()))
    }

    pub fn resolve_slash(line: &str, selected: usize) -> Option<(String, MenuAnswer)> {
        #[derive(Deserialize)]
        struct Resp {
            raw_json: String,
            answer: MenuAnswer,
        }
        let req = Frame::json(
            "client.resolve_slash",
            &json!({ "line": line, "selected": selected }),
        )
        .ok()?;
        let out = block_call(utility_bus(), "client.resolve_slash", req).ok()?;
        let resp: Option<Resp> = out.decode().ok()?;
        resp.map(|r| (r.raw_json, r.answer))
    }

    pub fn config_issues(raw_config: &str) -> Result<String, BusError> {
        let out = block_call(
            utility_bus(),
            "client.config_issues",
            Frame::new("client.config_issues", raw_config.as_bytes().to_vec()),
        )?;
        String::from_utf8(out.body).map_err(|e| BusError::invalid(e.to_string()))
    }

    pub fn log_kinds(scope: &str) -> Result<Vec<String>, BusError> {
        let out = block_call(
            utility_bus(),
            "client.log_kinds",
            Frame::new(scope, Vec::new()),
        )?;
        out.decode()
    }

    pub fn is_safe_relative(path: &str) -> bool {
        block_call(
            utility_bus(),
            "client.is_safe_relative",
            Frame::new(path, Vec::new()),
        )
        .map(|f| f.head == "true")
        .unwrap_or(false)
    }

    pub fn token_count(n: u64) -> String {
        block_call(
            utility_bus(),
            "client.token_count",
            Frame::new(n.to_string(), Vec::new()),
        )
        .ok()
        .and_then(|f| String::from_utf8(f.body).ok())
        .unwrap_or_else(|| n.to_string())
    }

    pub fn content_path(bytes: &[u8]) -> String {
        block_call(
            utility_bus(),
            "client.content_path",
            Frame::new("client.content_path", bytes.to_vec()),
        )
        .ok()
        .and_then(|f| String::from_utf8(f.body).ok())
        .unwrap_or_default()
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

    pub fn story_list_raw(&self) -> watch::Receiver<Option<Value>> {
        self.inner.stories_raw.clone()
    }

    pub fn narrator_list(&self) -> watch::Receiver<Option<Vec<NarratorView>>> {
        self.inner.narrators.clone()
    }

    pub fn narrator_list_raw(&self) -> watch::Receiver<Option<Value>> {
        self.inner.narrators_raw.clone()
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

    pub fn link_subscribe(&self) -> broadcast::Receiver<Frame> {
        self.inner.link_tx.subscribe()
    }

    // ---- Selection & Synchronous Viewport Queries ----

    pub fn select(&self, id: &str) {
        let _ = block_call(&self.inner.bus, "client.select", Frame::new(id, Vec::new()));
    }

    pub fn unselect(&self) {
        let _ = block_call(&self.inner.bus, "client.unselect", Frame::empty());
    }

    pub fn rescreen(&self, id: &str) {
        let _ = block_call(
            &self.inner.bus,
            "client.rescreen",
            Frame::new(id, Vec::new()),
        );
    }

    pub fn refresh_pending(&self, id: &str) {
        let _ = block_call(
            &self.inner.bus,
            "client.refresh_pending",
            Frame::new(id, Vec::new()),
        );
    }

    pub fn slot_at(&self, agent_id: &str, index: usize) -> Option<RowSlot> {
        let req = Frame::json(
            "client.slot_at",
            &json!({ "agent_id": agent_id, "index": index }),
        )
        .ok()?;
        let out = block_call(&self.inner.bus, "client.slot_at", req).ok()?;
        out.decode::<Option<RowSlot>>().ok().flatten()
    }

    pub fn media_size(&self, context: &str, path: &str) -> Option<(u32, u32)> {
        let req = Frame::json(
            "client.media_size",
            &json!({ "context": context, "path": path }),
        )
        .ok()?;
        let out = block_call(&self.inner.bus, "client.media_size", req).ok()?;
        out.decode().ok().flatten()
    }

    pub fn watch_row(&self, agent_id: &str, index: usize) -> BoxStream<'static, ()> {
        let bus = self.inner.bus.clone();
        let agent_id = agent_id.to_string();
        Box::pin(async_stream::stream! {
            let Ok(req) = Frame::json(
                "client.watch_row",
                &json!({ "agent_id": agent_id, "index": index }),
            ) else {
                return;
            };
            let Ok(mut stream) = bus.open("client.watch_row", req).await else {
                return;
            };
            while let Some(Ok(_)) = stream.next().await {
                yield ();
            }
        })
    }

    pub fn agents_stream(&self) -> BoxStream<'static, Result<Value, BusError>> {
        let bus = self.inner.bus.clone();
        Box::pin(async_stream::stream! {
            let mut stream = match bus.open("client.agents_stream", Frame::empty()).await {
                Ok(s) => s,
                Err(e) => {
                    yield Err(e);
                    return;
                }
            };
            while let Some(item) = stream.next().await {
                match item {
                    Ok(frame) => yield frame.decode::<Value>(),
                    Err(e) => yield Err(e),
                }
            }
        })
    }

    pub fn prompts_stream(&self, agent_id: &str) -> BoxStream<'static, Result<Value, BusError>> {
        let bus = self.inner.bus.clone();
        let agent_id = agent_id.to_string();
        Box::pin(async_stream::stream! {
            let mut stream = match bus
                .open("client.prompts_stream", Frame::new(agent_id, Vec::new()))
                .await
            {
                Ok(s) => s,
                Err(e) => {
                    yield Err(e);
                    return;
                }
            };
            while let Some(item) = stream.next().await {
                match item {
                    Ok(frame) => yield frame.decode::<Value>(),
                    Err(e) => yield Err(e),
                }
            }
        })
    }

    // ---- Async Commands & Binary Transfers ----

    pub async fn command(&self, cmd: Value) -> Result<String, BusError> {
        let req = Frame::json("client.command", &cmd)?;
        let out = self.inner.bus.call("client.command", req).await?;
        String::from_utf8(out.body).map_err(|e| BusError::invalid(e.to_string()))
    }

    pub async fn command_json(&self, cmd: Value) -> Result<Value, BusError> {
        let text = self.command(cmd).await?;
        serde_json::from_str(&text).map_err(|e| BusError::invalid(e.to_string()))
    }

    pub async fn media_path(&self, context: &str, path: &str) -> Result<PathBuf, BusError> {
        let req = Frame::json(
            "client.media_path",
            &json!({ "context": context, "path": path }),
        )?;
        let out = self.inner.bus.call("client.media_path", req).await?;
        let s = String::from_utf8(out.body).map_err(|e| BusError::invalid(e.to_string()))?;
        let path = PathBuf::from(s);
        Ok(match path.strip_prefix("/bundle") {
            Ok(relative) if relative.as_os_str().is_empty() => self.inner.sandbox_dir.clone(),
            Ok(relative) => self.inner.sandbox_dir.join(relative),
            Err(_) => path,
        })
    }

    pub async fn media_read(&self, context: &str, path: &str) -> Result<Vec<u8>, BusError> {
        let req = Frame::json(
            "client.media_read",
            &json!({ "context": context, "path": path }),
        )?;
        let out = self.inner.bus.call("client.media_read", req).await?;
        Ok(out.body)
    }

    pub async fn export_story(&self, id: &str) -> Result<Vec<u8>, BusError> {
        let out = self
            .inner
            .bus
            .call("client.export_story", Frame::new(id, Vec::new()))
            .await?;
        Ok(out.body)
    }

    pub async fn export_agent(&self, id: &str) -> Result<Vec<u8>, BusError> {
        let out = self
            .inner
            .bus
            .call("client.export_agent", Frame::new(id, Vec::new()))
            .await?;
        Ok(out.body)
    }

    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, BusError> {
        let out = self
            .inner
            .bus
            .call(
                "client.import_bundle",
                Frame::new("client.import_bundle", bytes),
            )
            .await?;
        String::from_utf8(out.body).map_err(|e| BusError::invalid(e.to_string()))
    }

    pub async fn link_send(&self, frame: Frame) -> Result<(), BusError> {
        self.inner
            .bus
            .call("client.link_send", frame)
            .await
            .map(|_| ())
    }

    pub async fn prompts_apply(&self, agent_id: &str, update: &str) -> Result<(), BusError> {
        let req = Frame::json(
            "client.prompts_apply",
            &json!({ "agent_id": agent_id, "update": update }),
        )?;
        self.inner
            .bus
            .call("client.prompts_apply", req)
            .await
            .map(|_| ())
    }
}
