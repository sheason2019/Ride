//! Native OS, process, filesystem-lock, and HTTP/WebSocket transport host
//! capabilities mounted on [`crate::Orchestrator`].
//!
//! Wasm modules (such as `ride_std.wasm`) run inside Wasmtime without direct
//! access to TCP sockets, TLS stacks, or child processes; [`KernelHost`]
//! mounts [`HttpHostModule`] and [`SysHostModule`] onto the kernel [`Bus`] and
//! bridges inbound Axum HTTP/WebSocket traffic onto `"http.handle"` and
//! `"http.ws"`.

use crate::wasm::{Bus, BusModule, Capability, Frame, ModuleManifest, Orchestrator, WasmRuntime};
use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use fs2::FileExt;
use futures::future::BoxFuture;
use futures::stream::{BoxStream, StreamExt};
use futures::{SinkExt, TryStreamExt};
use reqwest_eventsource::retry::Never;
use reqwest_eventsource::{Error as EventSourceError, Event as SseEvent, EventSource};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Maximum WebSocket frame/message size (1 GiB).
pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
pub const PING_EVERY: Duration = Duration::from_secs(10);
pub const QUIET_AFTER: Duration = Duration::from_secs(30);

// ---- Resource telemetry ----

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct ResourceSnapshot {
    pub pid: u32,
    pub process_cpu_pct: f32,
    pub process_mem_bytes: u64,
    pub host_cpu_pct: f32,
    pub host_mem_used_bytes: u64,
}

pub struct ResourceSampler {
    sys: System,
    pid: Pid,
}

impl Default for ResourceSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceSampler {
    pub fn new() -> Self {
        let pid = sysinfo::get_current_pid().unwrap_or(Pid::from_u32(0));
        let mut sampler = Self {
            sys: System::new(),
            pid,
        };
        let _ = sampler.refresh();
        sampler
    }

    pub fn refresh(&mut self) -> ResourceSnapshot {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.sys
            .refresh_processes(ProcessesToUpdate::Some(&[self.pid]), true);
        let ncpus = self.sys.cpus().len().max(1) as f32;
        let (process_cpu_pct, process_mem_bytes) = match self.sys.process(self.pid) {
            Some(proc) => (proc.cpu_usage() / ncpus, proc.memory()),
            None => (0.0, 0),
        };
        ResourceSnapshot {
            pid: self.pid.as_u32(),
            process_cpu_pct,
            process_mem_bytes,
            host_cpu_pct: self.sys.global_cpu_usage(),
            host_mem_used_bytes: self.sys.used_memory(),
        }
    }
}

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
    if daemon.is_some_and(|d| d.pid == std::process::id()) {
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

// ---- Wire payloads shared over the kernel Bus ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpSseRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireWsOpen {
    pub conn_id: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireBashRequest {
    pub command: String,
    pub timeout_ms: u64,
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireStdioRequest {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub cwd: PathBuf,
}

// ---- Outbound HTTP & SSE Host Module ----

#[derive(Clone)]
pub struct HttpHostModule {
    client: reqwest::Client,
}

impl Default for HttpHostModule {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpHostModule {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .pool_max_idle_per_host(0)
            .build()
            .expect("static reqwest client builds");
        Self { client }
    }
}

impl BusModule for HttpHostModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ride-kernel-http").with_capabilities([
            Capability::service("http.sse"),
            Capability::service("http.sse.stream"),
            Capability::service("http.fetch"),
        ])
    }

    fn call(&self, _bus: &Bus, target: &str, input: Frame) -> BoxFuture<'_, Result<Frame, String>> {
        let client = self.client.clone();
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse" => {
                    let req: HttpSseRequest = input.decode()?;
                    let mut builder = client.post(&req.url).json(&req.body);
                    for (k, v) in &req.headers {
                        builder = builder.header(k, v);
                    }
                    let mut events = EventSource::new(builder).map_err(|e| e.to_string())?;
                    events.set_retry_policy(Box::new(Never));
                    let mut events = std::pin::pin!(events);
                    let mut frames = Vec::new();
                    while let Some(ev) = events.next().await {
                        match ev {
                            Ok(SseEvent::Open) => continue,
                            Ok(SseEvent::Message(msg)) => frames.push(msg.data),
                            Err(EventSourceError::StreamEnded) => break,
                            Err(err) => return Err(err.to_string()),
                        }
                    }
                    Frame::json("http.sse", &frames)
                }
                "http.fetch" => {
                    let req: WireHttpRequest = input.decode()?;
                    let method = reqwest::Method::from_bytes(req.method.as_bytes())
                        .map_err(|e| e.to_string())?;
                    let body = base64::engine::general_purpose::STANDARD
                        .decode(req.body_b64.as_bytes())
                        .map_err(|e| e.to_string())?;
                    let mut builder = client.request(method, &req.path);
                    for (k, v) in &req.headers {
                        builder = builder.header(k, v);
                    }
                    if !body.is_empty() {
                        builder = builder.body(body);
                    }
                    let resp = builder.send().await.map_err(|e| e.to_string())?;
                    let status = resp.status().as_u16();
                    let headers = resp
                        .headers()
                        .iter()
                        .filter_map(|(k, v)| {
                            Some((k.as_str().to_string(), v.to_str().ok()?.into()))
                        })
                        .collect();
                    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
                    Frame::json(
                        &status.to_string(),
                        &WireHttpResponse {
                            status,
                            headers,
                            body_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
                        },
                    )
                }
                other => Err(format!("unknown http host service `{other}`")),
            }
        })
    }

    fn open(
        &self,
        _bus: &Bus,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
        let client = self.client.clone();
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse.stream" => {
                    let req: HttpSseRequest = input.decode()?;
                    let stream = async_stream::try_stream! {
                        let mut builder = client.post(&req.url).json(&req.body);
                        for (k, v) in &req.headers {
                            builder = builder.header(k, v);
                        }
                        let mut events = EventSource::new(builder).map_err(|e| e.to_string())?;
                        events.set_retry_policy(Box::new(Never));
                        let mut events = std::pin::pin!(events);
                        while let Some(ev) = events.next().await {
                            match ev {
                                Ok(SseEvent::Open) => continue,
                                Ok(SseEvent::Message(msg)) => {
                                    yield Frame::new("sse", msg.data.into_bytes());
                                }
                                Err(EventSourceError::StreamEnded) => break,
                                Err(err) => Err(err.to_string())?,
                            }
                        }
                    };
                    Ok(Box::pin(stream) as BoxStream<'static, Result<Frame, String>>)
                }
                other => Err(format!("unknown http host stream `{other}`")),
            }
        })
    }
}

// ---- OS / Process / Telemetry Host Module ----

pub struct SysHostModule {
    sampler: Arc<Mutex<ResourceSampler>>,
}

impl Default for SysHostModule {
    fn default() -> Self {
        Self::new()
    }
}

impl SysHostModule {
    pub fn new() -> Self {
        Self {
            sampler: Arc::new(Mutex::new(ResourceSampler::new())),
        }
    }
}

impl BusModule for SysHostModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ride-kernel-sys").with_capabilities([
            Capability::service("sys.sleep"),
            Capability::service("sys.info"),
            Capability::service("sys.machine_code"),
            Capability::service("sys.bash"),
            Capability::service("sys.stdio"),
        ])
    }

    fn call(&self, _bus: &Bus, target: &str, input: Frame) -> BoxFuture<'_, Result<Frame, String>> {
        let sampler = self.sampler.clone();
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "sys.sleep" => {
                    let ms: u64 = input.head.parse().unwrap_or(0);
                    if ms > 0 {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                    }
                    Ok(Frame::empty())
                }
                "sys.info" => {
                    let snap = sampler.lock().expect("sampler lock").refresh();
                    Frame::json("sys.info", &snap)
                }
                "sys.machine_code" => Ok(Frame::new(
                    "sys.machine_code",
                    host_machine_code().into_bytes(),
                )),
                other => Err(format!("unknown sys host service `{other}`")),
            }
        })
    }

    fn open(
        &self,
        _bus: &Bus,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "sys.bash" => {
                    let req: WireBashRequest = input.decode()?;
                    Ok(run_bash_stream(req))
                }
                "sys.stdio" => {
                    let req: WireStdioRequest = input.decode()?;
                    run_stdio_stream(req).await
                }
                other => Err(format!("unknown sys host stream `{other}`")),
            }
        })
    }
}

pub fn host_machine_code() -> String {
    #[cfg(target_os = "macos")]
    let raw = std::process::Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            let line = text.lines().find(|l| l.contains("IOPlatformUUID"))?;
            Some(line.split_once('=')?.1.replace(['"', ' '], ""))
        });
    #[cfg(target_os = "windows")]
    let raw = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            let line = text.lines().find(|l| l.contains("MachineGuid"))?;
            line.split_whitespace().last().map(str::to_string)
        });
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let raw = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok());

    let Some(trimmed) = raw
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.chars().all(|c| c == '0' || c == '-'))
    else {
        return String::new();
    };
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in trimmed.as_bytes() {
        hash ^= u128::from(*b);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    format!("{hash:032x}").chars().take(6).collect()
}

struct ProcessGroup(Option<u32>);

impl ProcessGroup {
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.take().and_then(|pid| i32::try_from(pid).ok()) {
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

fn pump_pipe(
    pipe: Option<impl AsyncRead + Unpin + Send + 'static>,
    head: &'static str,
    tx: mpsc::UnboundedSender<Frame>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else { return };
        let mut buf = [0u8; 4096];
        let mut kept = 0usize;
        let mut pending = Vec::new();
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if kept < 64 * 1024 {
                        let take = n.min(64 * 1024 - kept);
                        kept += take;
                        pending.extend_from_slice(&buf[..take]);
                        let end = match std::str::from_utf8(&pending) {
                            Err(e) if e.error_len().is_none() => e.valid_up_to(),
                            _ => pending.len(),
                        };
                        let rest = pending.split_off(end);
                        let text = String::from_utf8_lossy(&pending).into_owned();
                        pending = rest;
                        if !text.is_empty() {
                            let _ = tx.send(Frame::new(head, text.into_bytes()));
                        }
                    }
                }
            }
        }
        if !pending.is_empty() {
            let text = String::from_utf8_lossy(&pending).into_owned();
            let _ = tx.send(Frame::new(head, text.into_bytes()));
        }
    })
}

pub fn run_bash_stream(req: WireBashRequest) -> BoxStream<'static, Result<Frame, String>> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Frame>();
    let abort = tokio::spawn(async move {
        let mut shell = if cfg!(windows) {
            let mut cmd = tokio::process::Command::new("powershell");
            cmd.args(["-NoProfile", "-NoLogo", "-Command", &req.command]);
            cmd
        } else {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.args(["-c", &req.command]);
            #[cfg(unix)]
            cmd.process_group(0);
            cmd
        };
        if let Some(cwd) = req.cwd {
            shell.current_dir(cwd);
        }
        shell
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = match shell.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = tx.send(Frame::new("stderr", format!("spawn failed: {err}").into_bytes()));
                let _ = tx.send(Frame::new("exit", b"-1".to_vec()));
                return;
            }
        };
        let mut group = ProcessGroup(child.id());
        let mut out_task = pump_pipe(child.stdout.take(), "stdout", tx.clone());
        let mut err_task = pump_pipe(child.stderr.take(), "stderr", tx.clone());
        let budget = Duration::from_millis(req.timeout_ms.max(1));
        let (code, mut cut) = tokio::select! {
            _ = tx.closed() => {
                group.kill();
                let _ = child.kill().await;
                out_task.abort();
                err_task.abort();
                return;
            }
            outcome = tokio::time::timeout(budget, child.wait()) => match outcome {
                Ok(Ok(status)) => (status.code().unwrap_or(-1), false),
                Ok(Err(err)) => {
                    let _ = tx.send(Frame::new("stderr", format!("wait failed: {err}").into_bytes()));
                    (-1, false)
                }
                Err(_) => {
                    group.kill();
                    let _ = child.kill().await;
                    (-1, true)
                }
            },
        };
        group.0 = None;
        if tokio::time::timeout(Duration::from_millis(500), async {
            let _ = tokio::join!(&mut out_task, &mut err_task);
        })
        .await
        .is_err()
        {
            out_task.abort();
            err_task.abort();
            cut = true;
        }
        if cut {
            let _ = tx.send(Frame::new("cut", b"-1".to_vec()));
        } else {
            let _ = tx.send(Frame::new("exit", code.to_string().into_bytes()));
        }
    })
    .abort_handle();

    struct AbortBash(tokio::task::AbortHandle);
    impl Drop for AbortBash {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let guard = AbortBash(abort);
    async_stream::stream! {
        let _guard = guard;
        while let Some(frame) = rx.recv().await {
            yield Ok(frame);
        }
    }
    .boxed()
}

async fn run_stdio_stream(
    req: WireStdioRequest,
) -> Result<BoxStream<'static, Result<Frame, String>>, String> {
    let mut child = tokio::process::Command::new(&req.command)
        .args(&req.args)
        .envs(&req.env)
        .current_dir(&req.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn `{}`: {e}", req.command))?;
    let mut stdin = child.stdin.take().ok_or("source has no stdin")?;
    let stdout = child.stdout.take().ok_or("source has no stdout")?;
    let stderr = child.stderr.take().ok_or("source has no stderr")?;
    let name = req.name.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("source `{name}`: {line}");
        }
    });
    let mut lines = BufReader::new(stdout).lines();
    let init = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocol": 1, "name": req.name }
    });
    let line = format!("{init}\n");
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;
    let first = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .map_err(|_| format!("source `{}` did not answer initialize", req.name))?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("source `{}` closed during initialize", req.name))?;
    let reply: Value = serde_json::from_str(&first).map_err(|e| e.to_string())?;
    if reply.get("error").is_some() || reply.get("result").is_none() {
        return Err(format!("source `{}` refused initialize", req.name));
    }
    let stream = async_stream::try_stream! {
        let _child = child;
        let _stdin = stdin;
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            yield Frame::new("line", line.into_bytes());
        }
    };
    Ok(Box::pin(stream))
}

// ---- Daemon file lock & HTTP/WebSocket Server Host ----

pub fn acquire_exclusive_lock(lock_path: &Path) -> std::io::Result<Result<File, ()>> {
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Ok(file)),
        Err(err) if is_locked_error(&err) => Ok(Err(())),
        Err(err) => Err(err),
    }
}

pub fn is_file_locked(lock_path: &Path) -> bool {
    let Ok(file) = File::open(lock_path) else {
        return false;
    };
    matches!(FileExt::try_lock_shared(&file), Err(e) if is_locked_error(&e))
}

fn is_locked_error(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(33)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// A running Wasm-backed daemon instance hosted by [`Orchestrator`] and Axum.
pub struct HostedWasmServer {
    pub port: u16,
    pub orchestrator: Orchestrator,
    server: tokio::task::AbortHandle,
}

impl Drop for HostedWasmServer {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Boots `wasm_bytes` onto a fresh [`Orchestrator`] (with [`HttpHostModule`]
/// and [`SysHostModule`]), calls `"workspace.open"` with `init_frame`, and
/// starts serving HTTP + WebSocket on `bind`.
pub async fn serve_wasm_daemon(
    wasm_bytes: &[u8],
    init_frame: Frame,
    bind: SocketAddr,
) -> Result<HostedWasmServer, String> {
    let orchestrator = boot_wasm_orchestrator(wasm_bytes)?;
    orchestrator
        .bus()
        .call("workspace.open", init_frame)
        .await?;
    let (bound, server) = serve_orchestrator_http(orchestrator.clone(), bind)
        .await
        .map_err(|e| format!("bind {bind}: {e}"))?;
    Ok(HostedWasmServer {
        port: bound.port(),
        orchestrator,
        server,
    })
}

fn global_wasm_runtime() -> Result<&'static WasmRuntime, String> {
    static GLOBAL_WASM: std::sync::OnceLock<Result<WasmRuntime, String>> =
        std::sync::OnceLock::new();
    GLOBAL_WASM
        .get_or_init(WasmRuntime::new)
        .as_ref()
        .map_err(Clone::clone)
}

/// Boots an [`Orchestrator`] hosting `wasm_bytes` alongside [`HttpHostModule`]
/// and [`SysHostModule`].
pub fn boot_wasm_orchestrator(wasm_bytes: &[u8]) -> Result<Orchestrator, String> {
    let wasm = global_wasm_runtime()?;
    let module = wasm.load_module(wasm_bytes)?;
    Ok(Orchestrator::new()
        .with_module(HttpHostModule::new())
        .with_module(SysHostModule::new())
        .with_module(module))
}

#[derive(Clone)]
struct ServerState {
    orchestrator: Orchestrator,
    stopped: tokio::sync::watch::Receiver<()>,
}

/// Binds an Axum TCP/WebSocket server on `bind` and routes all `/api/link`,
/// WebSocket upgrades (`"http.ws"`), and HTTP requests (`"http.handle"`) onto
/// `orchestrator`.
pub async fn serve_orchestrator_http(
    orchestrator: Orchestrator,
    bind: impl ToSocketAddrs,
) -> std::io::Result<(SocketAddr, tokio::task::AbortHandle)> {
    let addr = bind
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "no bind address resolved"))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;

    let (alive, stopped) = tokio::sync::watch::channel(());
    let state = ServerState {
        orchestrator,
        stopped: stopped.clone(),
    };
    let app = Router::new()
        .route("/api/link", axum::routing::get(handle_link_ws))
        .fallback(handle_bus_request)
        .with_state(state);
    let app = app.layer(axum::middleware::from_fn(
        move |req, next: axum::middleware::Next| {
            let mut stopped = stopped.clone();
            async move {
                let resp = tokio::select! {
                    resp = next.run(req) => resp,
                    _ = stopped.changed() => {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                };
                let (parts, body) = resp.into_parts();
                let bytes = body.into_data_stream();
                let stream = async_stream::stream! {
                    tokio::pin!(bytes);
                    loop {
                        tokio::select! {
                            chunk = bytes.next() => match chunk {
                                Some(chunk) => yield chunk,
                                None => break,
                            },
                            _ = stopped.changed() => break,
                        }
                    }
                };
                Response::from_parts(parts, Body::from_stream(stream))
            }
        },
    ));

    let handle = tokio::spawn(async move {
        let _alive = alive;
        use axum::serve::ListenerExt;
        let listener = listener.tap_io(|stream| {
            let _ = stream.set_nodelay(true);
        });
        let _ = axum::serve(listener, app).await;
    })
    .abort_handle();

    Ok((bound, handle))
}

async fn handle_link_ws(State(state): State<ServerState>, upgrade: WebSocketUpgrade) -> Response {
    let orchestrator = state.orchestrator;
    let mut stopped = state.stopped;
    upgrade
        .max_message_size(MAX_SOCKET_FRAME_BYTES)
        .max_frame_size(MAX_SOCKET_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let (mut out, mut input) = socket.split();
            let (link_tx, mut link_rx) = mpsc::unbounded_channel::<Frame>();
            orchestrator.attach_link(link_tx);
            let bus = orchestrator.bus();
            let _ = bus.link_open(Frame::empty()).await;
            let mut beat = tokio::time::interval(PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut heard = Instant::now();
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    _ = beat.tick() => {
                        if heard.elapsed() >= QUIET_AFTER
                            || out.send(Message::Ping(Vec::new().into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Some(outbound) = link_rx.recv() => {
                        let Ok(text) = serde_json::to_string(&outbound) else { continue };
                        if out.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    frame = input.next() => {
                        let Some(Ok(message)) = frame else { break };
                        heard = Instant::now();
                        let Message::Text(text) = message else { continue };
                        let Ok(inbound) = serde_json::from_str::<Frame>(&text) else { continue };
                        let _ = bus.link_receive(inbound).await;
                    }
                }
            }
            let _ = bus.link_close().await;
            let _ = out.close().await;
        })
}

async fn handle_bus_request(State(state): State<ServerState>, req: Request<Body>) -> Response {
    let orchestrator = state.orchestrator;
    let mut stopped = state.stopped;
    let (mut parts, body) = req.into_parts();
    let method = parts.method.as_str().to_string();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();

    let bus = orchestrator.bus();

    if let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut parts, &orchestrator).await {
        let conn_id = Uuid::new_v4().to_string();
        let open_req = WireWsOpen {
            conn_id: conn_id.clone(),
            path,
            query,
            headers,
        };
        let Ok(frame) = Frame::json(&conn_id, &open_req) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        match bus.open("http.ws", frame).await {
            Ok(mut outbound) => {
                return upgrade
                    .max_message_size(MAX_SOCKET_FRAME_BYTES)
                    .max_frame_size(MAX_SOCKET_FRAME_BYTES)
                    .on_upgrade(move |socket| async move {
                        let (mut out, mut input) = socket.split();
                        let mut beat = tokio::time::interval(PING_EVERY);
                        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        let mut heard = Instant::now();
                        loop {
                            tokio::select! {
                                _ = stopped.changed() => break,
                                _ = beat.tick() => {
                                    if heard.elapsed() >= QUIET_AFTER
                                        || out.send(Message::Ping(Vec::new().into())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                item = outbound.next() => {
                                    let Some(Ok(frame)) = item else { break };
                                    let Ok(text) = String::from_utf8(frame.body) else { continue };
                                    if out.send(Message::Text(text.into())).await.is_err() {
                                        break;
                                    }
                                }
                                incoming = input.next() => {
                                    let Some(Ok(msg)) = incoming else { break };
                                    heard = Instant::now();
                                    if let Message::Text(text) = msg {
                                        let _ = bus
                                            .publish(
                                                "http.ws.in",
                                                Frame::new(&conn_id, text.as_bytes().to_vec()),
                                            )
                                            .await;
                                    } else if matches!(msg, Message::Close(_)) {
                                        break;
                                    }
                                }
                            }
                        }
                        let _ = bus
                            .publish("http.ws.close", Frame::new(&conn_id, Vec::new()))
                            .await;
                        let _ = out.close().await;
                    });
            }
            Err(err) => return error_string_to_response(&err),
        }
    }

    if method == "POST"
        && let Some(task_id) = path.strip_prefix("/api/exec/")
    {
        let task_id = task_id.to_string();
        let auth_req = WireHttpRequest {
            method,
            path,
            query,
            headers,
            body_b64: String::new(),
        };
        let Ok(auth_frame) = Frame::json("http.exec.auth", &auth_req) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        if let Err(err) = bus.call("http.exec.auth", auth_frame).await {
            return error_string_to_response(&err);
        }
        let mut bytes = body.into_data_stream();
        let mut buffer = Vec::new();
        while let Some(Ok(chunk)) = bytes.next().await {
            buffer.extend_from_slice(&chunk);
            while let Some(newline) = buffer.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=newline).collect();
                match bus.call("http.exec.line", Frame::new(&task_id, line)).await {
                    Ok(resp) if resp.head == "done" => {
                        return exec_json_response(StatusCode::OK, &resp.body);
                    }
                    Ok(_) => {}
                    Err(err) => return error_string_to_response(&err),
                }
            }
        }
        return match bus
            .call("http.exec.eof", Frame::new(&task_id, buffer))
            .await
        {
            Ok(resp) => exec_json_response(StatusCode::OK, &resp.body),
            Err(err) => error_string_to_response(&err),
        };
    }

    let body_bytes = match axum::body::to_bytes(body, 600 * 1024 * 1024).await {
        Ok(b) => b,
        Err(err) => return (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
    };
    let wire_req = WireHttpRequest {
        method,
        path,
        query,
        headers,
        body_b64: base64::engine::general_purpose::STANDARD.encode(&body_bytes),
    };
    let Ok(req_frame) = Frame::json("http.request", &wire_req) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match bus.call("http.handle", req_frame).await {
        Ok(resp_frame) => {
            let Ok(wire_resp) = resp_frame.decode::<WireHttpResponse>() else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            let status =
                StatusCode::from_u16(wire_resp.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let mut header_map = HeaderMap::new();
            for (k, v) in wire_resp.headers {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(&v),
                ) {
                    header_map.insert(name, val);
                }
            }
            let body = base64::engine::general_purpose::STANDARD
                .decode(wire_resp.body_b64.as_bytes())
                .unwrap_or_default();
            (status, header_map, body).into_response()
        }
        Err(err) => error_string_to_response(&err),
    }
}

fn exec_json_response(status: StatusCode, body: &[u8]) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (status, headers, body.to_vec()).into_response()
}

fn error_string_to_response(err: &str) -> Response {
    if let Some((code_str, body)) = err.split_once(':')
        && let Ok(code) = code_str.parse::<u16>()
        && let Ok(status) = StatusCode::from_u16(code)
    {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        return (status, headers, body.to_string()).into_response();
    }
    (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
}

/// Helper for `install_kernel_host!` macro: opens an `"http.sse.stream"` stream
/// on `http_mod` and converts each frame via `map_frame` without requiring
/// `futures` or `async-stream` in the macro caller's crate.
pub fn bridge_sse_stream<T: Send + 'static>(
    http_mod: HttpHostModule,
    bus: Bus,
    req: HttpSseRequest,
    map_frame: fn(String, Vec<u8>) -> T,
) -> std::pin::Pin<Box<dyn futures::Stream<Item = Result<T, String>> + Send>> {
    Box::pin(async_stream::try_stream! {
        let frame = Frame::json("http.sse.stream", &req)?;
        let mut s = http_mod.open(&bus, "http.sse.stream", frame).await?;
        while let Some(item) = s.next().await {
            let f = item?;
            yield map_frame(f.head, f.body);
        }
    })
}

/// Helper for `install_kernel_host!` macro: maps `run_bash_stream` frames.
pub fn bridge_bash_stream<T: Send + 'static>(
    req: WireBashRequest,
    map_frame: fn(String, Vec<u8>) -> T,
) -> std::pin::Pin<Box<dyn futures::Stream<Item = Result<T, String>> + Send>> {
    run_bash_stream(req)
        .map(move |res| res.map(|f| map_frame(f.head, f.body)))
        .boxed()
}

/// Helper for `install_kernel_host!` macro: opens `"sys.stdio"` and maps frames.
pub async fn bridge_stdio_stream<T: Send + 'static>(
    bus: Bus,
    req: WireStdioRequest,
    map_frame: fn(String, Vec<u8>) -> T,
) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<T, String>> + Send>>, String> {
    let sys_mod = SysHostModule::new();
    let frame = Frame::json("sys.stdio", &req)?;
    let s = sys_mod.open(&bus, "sys.stdio", frame).await?;
    Ok(s.map(move |res| res.map(|f| map_frame(f.head, f.body)))
        .boxed())
}

// ---- Native Client HTTP & WebSocket Dialer ----

#[derive(Clone)]
pub struct ClientSocket {
    http: reqwest::Client,
}

impl Default for ClientSocket {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientSocket {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
        }
    }

    pub async fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
        let mut req = self.http.request(method, url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let out_headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok((status, out_headers, bytes))
    }

    pub async fn post_stream(
        &self,
        url: &str,
        headers: &[(String, String)],
        lines: BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
    ) -> Result<(u16, Vec<u8>), String> {
        let mut req = self.http.post(url).body(reqwest::Body::wrap_stream(lines));
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok((status, bytes))
    }

    pub async fn post_stream_vec(
        &self,
        url: &str,
        headers: &[(String, String)],
        lines: std::pin::Pin<
            Box<dyn futures::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send>,
        >,
    ) -> Result<(u16, Vec<u8>), String> {
        let mapped = lines.map(|res| res.map(bytes::Bytes::from)).boxed();
        self.post_stream(url, headers, mapped).await
    }

    pub async fn connect_ws(
        &self,
        ws_url: &str,
        headers: &[(String, String)],
    ) -> Result<
        (
            BoxStream<'static, Result<String, String>>,
            mpsc::Sender<String>,
        ),
        (Option<u16>, String),
    > {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

        let mut request = ws_url
            .into_client_request()
            .map_err(|e| (None, format!("socket: {e}")))?;
        for (name, value) in headers {
            if let (Ok(hname), Ok(hval)) = (
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes()),
                tokio_tungstenite::tungstenite::http::HeaderValue::from_str(value),
            ) {
                request.headers_mut().insert(hname, hval);
            }
        }
        let mut config = WebSocketConfig::default();
        config.max_message_size = Some(MAX_SOCKET_FRAME_BYTES);
        config.max_frame_size = Some(MAX_SOCKET_FRAME_BYTES);
        let (frames, _) =
            tokio_tungstenite::connect_async_tls_with_config(request, Some(config), true, None)
                .await
                .map_err(|err| {
                    if let tokio_tungstenite::tungstenite::Error::Http(resp) = &err {
                        let status = resp.status().as_u16();
                        let body = resp
                            .body()
                            .as_deref()
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .unwrap_or_default()
                            .to_string();
                        return (Some(status), body);
                    }
                    (None, format!("socket: {err}"))
                })?;

        let (mut sink, input) = frames.split();
        let (egress, mut outgoing) = mpsc::channel::<String>(256);
        let (closed_tx, mut closed_rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            let mut beat = tokio::time::interval(PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = &mut closed_rx => break,
                    _ = beat.tick() => {
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Ping(Vec::new().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(text) = outgoing.recv() => {
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Text(text.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let _ = sink.close().await;
        });

        let stream = async_stream::try_stream! {
            let _closed = closed_tx;
            tokio::pin!(input);
            let mut deadline = Box::pin(tokio::time::sleep(QUIET_AFTER));
            loop {
                let outcome = tokio::select! {
                    _ = &mut deadline => Err(format!("stream silent for {}s", QUIET_AFTER.as_secs())),
                    next = input.next() => Ok(next),
                };
                let Some(frame) = outcome? else { break };
                deadline.as_mut().reset(tokio::time::Instant::now() + QUIET_AFTER);
                match frame.map_err(|e| format!("socket: {e}"))? {
                    tokio_tungstenite::tungstenite::Message::Text(text) => {
                        yield text.to_string();
                    }
                    tokio_tungstenite::tungstenite::Message::Close(_) => break,
                    _ => {}
                }
            }
        };

        Ok((Box::pin(stream.map_err(|e: String| e)), egress))
    }
}
