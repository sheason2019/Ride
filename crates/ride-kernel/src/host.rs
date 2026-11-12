//! Native OS, process, filesystem-lock, and HTTP/WebSocket transport host
//! capabilities mounted on [`crate::Orchestrator`].
//!
//! Wasm modules (such as `ride_std.wasm`) run inside Wasmtime without direct
//! access to TCP sockets, TLS stacks, or child processes; [`KernelHost`]
//! mounts [`HttpHostModule`] and [`SysHostModule`] onto the kernel [`Bus`] and
//! bridges inbound Axum HTTP/WebSocket traffic onto `"http.handle"` and
//! `"http.ws"`.

use crate::auth::{AuthGate, AuthReply, ClientCredential};
pub use crate::wasm::ResourceSnapshot;
use crate::wasm::{
    BundleContext, BundleManifest, Bus, BusError, BusModule, CallContext, DangerousPermission,
    Frame, ModuleManifest, ModulePhase, ModuleTarget, Orchestrator, WasmRuntime,
};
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
pub struct WireWsConnect {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireSysEnv {
    pub cwd: String,
    pub os: String,
    pub arch: String,
    pub machine_code: String,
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

// ---- Outbound HTTP, SSE & WebSocket Host Module ----

type PostStreams = Arc<
    Mutex<
        std::collections::HashMap<
            String,
            (
                mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
                tokio::sync::oneshot::Receiver<Result<(u16, Vec<u8>), String>>,
            ),
        >,
    >,
>;

type WsOutbounds = Arc<Mutex<std::collections::HashMap<String, mpsc::Sender<String>>>>;

#[derive(Clone)]
pub struct HttpHostModule {
    target: ModuleTarget,
    client: reqwest::Client,
    socket: ClientSocket,
    post_streams: PostStreams,
    ws_outbounds: WsOutbounds,
    auth: Option<ClientCredential>,
}

impl Default for HttpHostModule {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpHostModule {
    pub fn new() -> Self {
        Self::for_target(ModuleTarget::Kernel, None)
    }

    pub fn for_client(auth: ClientCredential) -> Self {
        Self::for_target(ModuleTarget::Client, Some(auth))
    }

    pub fn for_target(target: ModuleTarget, auth: Option<ClientCredential>) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .pool_max_idle_per_host(0)
            .build()
            .expect("static reqwest client builds");
        Self {
            target,
            client,
            socket: ClientSocket::new(),
            post_streams: Arc::default(),
            ws_outbounds: Arc::default(),
            auth,
        }
    }

    /// Adds this client's session cookie to an outbound request unless the
    /// caller already set one.
    fn authorize(
        auth: &Option<ClientCredential>,
        headers: &mut Vec<(String, String)>,
    ) -> Result<(), BusError> {
        let Some(auth) = auth else {
            return Ok(());
        };
        if headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
        {
            return Ok(());
        }
        let token = auth
            .token()
            .map_err(|err| BusError::new("auth", err.to_string()).with_status(401))?;
        headers.push((
            "Cookie".into(),
            format!("{}={token}", crate::auth::SESSION_COOKIE),
        ));
        Ok(())
    }
}

impl BusModule for HttpHostModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ride-kernel-http")
            .with_target(self.target)
            .with_phase(ModulePhase::Core)
            .with_accepts([
                "http.sse",
                "http.sse.stream",
                "http.fetch",
                "http.stream.open",
                "http.stream.chunk",
                "http.stream.end",
                "ws.open",
                "ws.send",
                "ws.close",
            ])
    }

    fn call(
        &self,
        _bus: &Bus,
        _ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<Frame, BusError>> {
        let client = self.client.clone();
        let socket = self.socket.clone();
        let post_streams = self.post_streams.clone();
        let ws_outbounds = self.ws_outbounds.clone();
        let auth = self.auth.clone();
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse" => {
                    let mut req: HttpSseRequest = input.decode()?;
                    Self::authorize(&auth, &mut req.headers)?;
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
                            Err(err) => return Err(BusError::internal(err.to_string())),
                        }
                    }
                    Frame::json("http.sse", &frames)
                }
                "http.fetch" => {
                    let mut req: WireHttpRequest = input.decode()?;
                    Self::authorize(&auth, &mut req.headers)?;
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
                "http.stream.open" => {
                    let mut req: WireHttpRequest = input.decode()?;
                    Self::authorize(&auth, &mut req.headers)?;
                    let stream_id = Uuid::new_v4().to_string();
                    let (tx, rx) = mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(64);
                    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
                    let url = req.path;
                    let headers = req.headers;
                    tokio::spawn(async move {
                        let body_stream = futures::stream::unfold(rx, |mut rx| async move {
                            let chunk = rx.recv().await?;
                            Some((chunk, rx))
                        })
                        .boxed();
                        let _ = done_tx.send(socket.post_stream(&url, &headers, body_stream).await);
                    });
                    post_streams
                        .lock()
                        .expect("post_streams lock")
                        .insert(stream_id.clone(), (tx, done_rx));
                    Ok(Frame::new(stream_id, Vec::new()))
                }
                "http.stream.chunk" => {
                    let tx = post_streams
                        .lock()
                        .expect("post_streams lock")
                        .get(&input.head)
                        .map(|(tx, _)| tx.clone());
                    let Some(tx) = tx else {
                        return Err("stream closed".into());
                    };
                    tx.send(Ok(bytes::Bytes::from(input.body)))
                        .await
                        .map_err(|_| "stream receiver dropped".to_string())?;
                    Ok(Frame::empty())
                }
                "http.stream.end" => {
                    let removed = post_streams
                        .lock()
                        .expect("post_streams lock")
                        .remove(&input.head);
                    let Some((tx, done_rx)) = removed else {
                        return Err("stream not found".into());
                    };
                    drop(tx);
                    let (status, bytes) = done_rx
                        .await
                        .map_err(|_| "stream task cancelled".to_string())??;
                    Frame::json(
                        &status.to_string(),
                        &WireHttpResponse {
                            status,
                            headers: Vec::new(),
                            body_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
                        },
                    )
                }
                "ws.send" => {
                    let tx = ws_outbounds
                        .lock()
                        .expect("ws_outbounds lock")
                        .get(&input.head)
                        .cloned();
                    let Some(tx) = tx else {
                        return Err("socket closed".into());
                    };
                    let text = String::from_utf8(input.body).map_err(|e| e.to_string())?;
                    tx.try_send(text)
                        .map_err(|_| "socket send buffer full or closed".to_string())?;
                    Ok(Frame::empty())
                }
                "ws.close" => {
                    ws_outbounds
                        .lock()
                        .expect("ws_outbounds lock")
                        .remove(&input.head);
                    Ok(Frame::empty())
                }
                other => Err(BusError::not_found(format!(
                    "unknown http host service `{other}`"
                ))),
            }
        })
    }

    fn open(
        &self,
        _bus: &Bus,
        _ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, BusError>>, BusError>> {
        let client = self.client.clone();
        let socket = self.socket.clone();
        let ws_outbounds = self.ws_outbounds.clone();
        let auth = self.auth.clone();
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse.stream" => {
                    let mut req: HttpSseRequest = input.decode()?;
                    Self::authorize(&auth, &mut req.headers)?;
                    let stream = async_stream::try_stream! {
                        let mut builder = client.post(&req.url).json(&req.body);
                        for (k, v) in &req.headers {
                            builder = builder.header(k, v);
                        }
                        let mut events = EventSource::new(builder)
                            .map_err(|e| BusError::internal(e.to_string()))?;
                        events.set_retry_policy(Box::new(Never));
                        let mut events = std::pin::pin!(events);
                        while let Some(ev) = events.next().await {
                            match ev {
                                Ok(SseEvent::Open) => continue,
                                Ok(SseEvent::Message(msg)) => {
                                    yield Frame::new("sse", msg.data.into_bytes());
                                }
                                Err(EventSourceError::StreamEnded) => break,
                                Err(err) => Err(BusError::internal(err.to_string()))?,
                            }
                        }
                    };
                    Ok(Box::pin(stream) as BoxStream<'static, Result<Frame, BusError>>)
                }
                "ws.open" => {
                    let mut req: WireWsConnect = input.decode()?;
                    Self::authorize(&auth, &mut req.headers)?;
                    let (mut inbound, egress) = socket
                        .connect_ws(&req.url, &req.headers)
                        .await
                        .map_err(|(status, msg)| match status {
                            Some(code) => BusError::new("http", msg).with_status(code),
                            None => BusError::internal(msg),
                        })?;
                    let ws_id = Uuid::new_v4().to_string();
                    ws_outbounds
                        .lock()
                        .expect("ws_outbounds lock")
                        .insert(ws_id.clone(), egress);
                    struct WsDropGuard {
                        id: String,
                        map: WsOutbounds,
                    }
                    impl Drop for WsDropGuard {
                        fn drop(&mut self) {
                            self.map.lock().expect("ws_outbounds lock").remove(&self.id);
                        }
                    }
                    let guard = WsDropGuard {
                        id: ws_id.clone(),
                        map: ws_outbounds,
                    };
                    let stream = async_stream::stream! {
                        let _guard = guard;
                        yield Ok(Frame::new("open", ws_id.into_bytes()));
                        while let Some(item) = inbound.next().await {
                            match item {
                                Ok(text) => yield Ok(Frame::new("text", text.into_bytes())),
                                Err(err) => {
                                    yield Ok(Frame::new("err", err.into_bytes()));
                                    break;
                                }
                            }
                        }
                    };
                    Ok(Box::pin(stream) as BoxStream<'static, Result<Frame, BusError>>)
                }
                other => Err(BusError::not_found(format!(
                    "unknown http host stream `{other}`"
                ))),
            }
        })
    }
}

// ---- OS / Process / Telemetry Host Module ----

pub struct SysHostModule {
    target: ModuleTarget,
    sampler: Arc<Mutex<ResourceSampler>>,
    auth: Option<AuthGate>,
    paths: RidePaths,
}

impl SysHostModule {
    pub fn new(auth: AuthGate, paths: RidePaths) -> Self {
        Self::for_target(ModuleTarget::Kernel, Some(auth), paths)
    }

    pub fn for_client(paths: RidePaths) -> Self {
        Self::for_target(ModuleTarget::Client, None, paths)
    }

    pub fn for_target(target: ModuleTarget, auth: Option<AuthGate>, paths: RidePaths) -> Self {
        Self {
            target,
            sampler: Arc::new(Mutex::new(ResourceSampler::new())),
            auth,
            paths,
        }
    }
}

impl BusModule for SysHostModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ride-kernel-sys")
            .with_target(self.target)
            .with_phase(ModulePhase::Core)
            .with_accepts([
                "sys.sleep",
                "sys.info",
                "sys.machine_code",
                "sys.env",
                "sys.bash",
                "sys.stdio",
                "sys.config.load",
                "sys.config.save",
                "daemon.embedded",
                "daemon.running_url",
            ])
    }

    fn call(
        &self,
        bus: &Bus,
        ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<Frame, BusError>> {
        let sampler = self.sampler.clone();
        let auth = self.auth.clone();
        let paths = self.paths.clone();
        let host_env = bus.caller_has_permission(&ctx.caller, DangerousPermission::HostEnv);
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "sys.sleep" => {
                    let ms: u64 = input
                        .head
                        .parse()
                        .ok()
                        .or_else(|| std::str::from_utf8(&input.body).ok()?.parse().ok())
                        .unwrap_or(0);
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
                "sys.env" => {
                    let cwd = if host_env {
                        std::env::current_dir()
                            .map(|d| d.display().to_string())
                            .unwrap_or_default()
                    } else {
                        "/bundle".into()
                    };
                    let machine_code = if host_env {
                        host_machine_code()
                    } else {
                        String::new()
                    };
                    Frame::json(
                        "sys.env",
                        &WireSysEnv {
                            cwd,
                            os: std::env::consts::OS.into(),
                            arch: std::env::consts::ARCH.into(),
                            machine_code,
                        },
                    )
                }
                "sys.config.load" => {
                    let Some(auth) = auth else {
                        return Err(BusError::new(
                            "unavailable",
                            "config is served by the kernel host",
                        ));
                    };
                    let loaded = DaemonConfig::load(paths.root().to_path_buf())?;
                    auth.admit(loaded.remote_secret.clone())
                        .map_err(|err| BusError::internal(err.to_string()))?;
                    Frame::json("sys.config.load", &loaded.config)
                }
                "sys.config.save" => {
                    let config: Value = input.decode()?;
                    DaemonConfig::save_config(paths.root(), &config)?;
                    Frame::json("sys.config.save", &config)
                }
                "daemon.embedded" => {
                    let paths = if input.head.is_empty() {
                        RidePaths::default()
                    } else {
                        RidePaths::new(input.head)
                    };
                    let url = Daemon::embedded_in(&paths)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(Frame::new("daemon.embedded", url.into_bytes()))
                }
                "daemon.running_url" => {
                    let paths = if input.head.is_empty() {
                        RidePaths::default()
                    } else {
                        RidePaths::new(input.head)
                    };
                    let url = Daemon::running_url(&paths).unwrap_or_default();
                    Ok(Frame::new("daemon.running_url", url.into_bytes()))
                }
                other => Err(BusError::not_found(format!(
                    "unknown sys host service `{other}`"
                ))),
            }
        })
    }

    fn open(
        &self,
        bus: &Bus,
        ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, BusError>>, BusError>> {
        let allowed = bus.caller_has_permission(&ctx.caller, DangerousPermission::HostExec);
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "sys.bash" => {
                    if !allowed {
                        return Err(denied_host_exec());
                    }
                    let req: WireBashRequest = input.decode()?;
                    Ok(run_bash_stream(req))
                }
                "sys.stdio" => {
                    if !allowed {
                        return Err(denied_host_exec());
                    }
                    let req: WireStdioRequest = input.decode()?;
                    run_stdio_stream(req).await
                }
                other => Err(BusError::not_found(format!(
                    "unknown sys host stream `{other}`"
                ))),
            }
        })
    }
}

fn denied_host_exec() -> BusError {
    BusError::new(
        "permission_denied",
        "bundle lacks dangerous permission `host_exec`",
    )
    .with_status(403)
}

static DECLARED_MACHINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn declare_machine(identifier: impl Into<String>) {
    let identifier = identifier.into().trim().to_string();
    if !identifier.is_empty() {
        let _ = DECLARED_MACHINE.set(identifier);
    }
}

pub fn host_machine_code() -> String {
    if let Some(declared) = DECLARED_MACHINE.get() {
        return fold_machine_id(declared);
    }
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
    fold_machine_id(&trimmed)
}

fn fold_machine_id(raw: &str) -> String {
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in raw.as_bytes() {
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

pub fn run_bash_stream(req: WireBashRequest) -> BoxStream<'static, Result<Frame, BusError>> {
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
) -> Result<BoxStream<'static, Result<Frame, BusError>>, BusError> {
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
        return Err(BusError::internal(format!(
            "source `{}` refused initialize",
            req.name
        )));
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
    let home = serde_json::from_slice::<Value>(&init_frame.body)
        .ok()
        .and_then(|value| value["config"]["home"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| RidePaths::default().root().to_path_buf());
    let paths = RidePaths::new(home);
    let bundle = ride_std_bundle(&paths)?;
    let mut init: Value = serde_json::from_slice(&init_frame.body)
        .map_err(|err| format!("workspace.open init: {err}"))?;
    init["bundle_host_dir"] = serde_json::json!(paths.bundle_sandbox(&bundle.name));
    let auth = AuthGate::open(&paths).map_err(|err| err.to_string())?;
    auth.admit(init["config"]["remote_secret"].as_str().map(str::to_string))
        .map_err(|err| err.to_string())?;
    if let Some(config) = init["config"].as_object_mut() {
        config.remove("remote_secret");
    }
    let init_frame = Frame::json(&init_frame.head, &init).map_err(|err| err.message)?;
    let orchestrator = boot_wasm_orchestrator(wasm_bytes, &paths, auth.clone())?;
    orchestrator
        .bus()
        .call("workspace.open", init_frame)
        .await
        .map_err(|err| err.to_string())?;
    let (bound, server) = serve_orchestrator_http(orchestrator.clone(), bind, auth)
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

const RIDE_STD_BUNDLE: &str = include_str!("../../ride-std/bundle.json");

fn ride_std_bundle(paths: &RidePaths) -> Result<BundleManifest, String> {
    let external = paths.bundle_manifest("ride-std");
    let raw = std::fs::read_to_string(&external).unwrap_or_else(|_| RIDE_STD_BUNDLE.to_string());
    BundleManifest::parse(&raw)
}

fn bundle_module<'a>(
    manifest: &'a BundleManifest,
    target: ModuleTarget,
    name: &str,
) -> Result<&'a ModuleManifest, String> {
    manifest
        .modules
        .iter()
        .find(|module| module.target == target && module.name == name)
        .ok_or_else(|| {
            format!(
                "bundle `{}` has no `{name}` module for {target:?}",
                manifest.name
            )
        })
}

/// Boots an [`Orchestrator`] hosting `wasm_bytes` alongside [`HttpHostModule`]
/// and [`SysHostModule`].
pub fn boot_wasm_orchestrator(
    wasm_bytes: &[u8],
    paths: &RidePaths,
    auth: AuthGate,
) -> Result<Orchestrator, String> {
    let manifest = ride_std_bundle(paths)?;
    let module = bundle_module(&manifest, ModuleTarget::Kernel, "ride-std")?.clone();
    let context = BundleContext::new(
        manifest.name.clone(),
        paths.bundle_sandbox(&manifest.name),
        manifest.permissions.clone(),
    );
    let wasm = global_wasm_runtime()?;
    let prepared = wasm.prepare_module(module, context, wasm_bytes)?;
    Ok(Orchestrator::new()
        .with_module(HttpHostModule::new())
        .with_module(SysHostModule::new(auth, paths.clone()))
        .with_module(prepared))
}

/// Boots a `ModuleTarget::Client` [`Orchestrator`] hosting `wasm_bytes`
/// alongside client-targeted [`HttpHostModule`] and [`SysHostModule`].
pub fn boot_client_orchestrator(
    wasm_bytes: &[u8],
    paths: &RidePaths,
    credential: ClientCredential,
) -> Result<Orchestrator, String> {
    let manifest = ride_std_bundle(paths)?;
    let module = bundle_module(&manifest, ModuleTarget::Client, "ride-std-client")?.clone();
    let context = BundleContext::new(
        manifest.name.clone(),
        paths.bundle_sandbox(&manifest.name),
        manifest.permissions.clone(),
    );
    let wasm = global_wasm_runtime()?;
    let prepared = wasm.prepare_module(module, context, wasm_bytes)?;
    Ok(Orchestrator::for_client()
        .with_module(HttpHostModule::for_client(credential))
        .with_module(SysHostModule::for_client(paths.clone()))
        .with_module(prepared))
}

// ---- Workspace Paths, URL Helpers & Native Wasm Daemon Launcher ----

pub const DEFAULT_PORT: u16 = 17433;

pub fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn is_loopback(typed: &str) -> bool {
    let Ok(url) = url::Url::parse(typed) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

pub fn daemon_url(typed: &str) -> Result<String, String> {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() {
        return Err("The URL is empty.".into());
    }
    let url = if typed.contains("://") {
        typed.to_string()
    } else {
        let host = typed
            .split('/')
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default();
        let scheme = if is_local_host(host) { "http" } else { "https" };
        format!("{scheme}://{typed}")
    };
    let parsed = url::Url::parse(&url).map_err(|e| format!("Not a URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("The URL must start with http:// or https://".into());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("The URL has no host.".into());
    }
    Ok(url)
}

fn is_local_host(host: &str) -> bool {
    if matches!(host, "localhost" | "::1" | "[::1]") || host.starts_with("127.") {
        return true;
    }
    let octets: Option<Vec<u8>> = host.split('.').map(|part| part.parse().ok()).collect();
    match octets.as_deref() {
        Some([10, ..]) => true,
        Some([192, 168, ..]) => true,
        Some([172, second, ..]) if (16..=31).contains(second) => true,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RidePaths {
    root: PathBuf,
}

impl Default for RidePaths {
    fn default() -> Self {
        Self::new(default_home_dir().join(".ride"))
    }
}

fn default_home_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(dir) = android_files_dir() {
        return dir;
    }
    if let Ok(base) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        return PathBuf::from(base);
    }
    PathBuf::from(".")
}

#[cfg(target_os = "android")]
fn android_files_dir() -> Option<PathBuf> {
    let cmdline = std::fs::read("/proc/self/cmdline").ok()?;
    let end = cmdline
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(cmdline.len());
    let proc_name = std::str::from_utf8(&cmdline[..end]).ok()?.trim();
    let pkg = proc_name.split(':').next()?.trim();
    if pkg.is_empty() || pkg.contains('/') {
        return None;
    }
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let uid: u32 = status
        .lines()
        .find_map(|line| {
            line.strip_prefix("Uid:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let user = uid / 100_000;
    for base in [
        PathBuf::from(format!("/data/user/{user}/{pkg}")),
        PathBuf::from(format!("/data/data/{pkg}")),
    ] {
        if base.exists() {
            let files = base.join("files");
            let _ = std::fs::create_dir_all(&files);
            return Some(files);
        }
    }
    None
}

impl RidePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn daemon_lock(&self) -> PathBuf {
        self.root.join("daemon.lock")
    }

    pub fn daemon_holder(&self) -> PathBuf {
        self.root.join("daemon.json")
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn jwt_key(&self) -> PathBuf {
        self.root.join("jwt-key")
    }

    /// The private data directory a bundle's modules share (`/bundle`).
    pub fn bundle_sandbox(&self, bundle_name: &str) -> PathBuf {
        let name: String = bundle_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.root.join("bundles").join(name).join("data")
    }

    /// The `bundle.json` a bundle keeps, when one was installed beside its data.
    pub fn bundle_manifest(&self, bundle_name: &str) -> PathBuf {
        self.root
            .join("bundles")
            .join(bundle_name)
            .join("bundle.json")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub home: PathBuf,
    #[serde(default = "default_config_object")]
    pub config: Value,
    pub bind: std::net::IpAddr,
    pub port: u16,
    #[serde(default)]
    pub remote_secret: Option<String>,
}

fn default_config_object() -> Value {
    serde_json::json!({})
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            home: RidePaths::default().root().to_path_buf(),
            config: default_config_object(),
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            remote_secret: None,
        }
    }
}

impl DaemonConfig {
    pub fn load(home: PathBuf) -> Result<Self, DaemonError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let (config, remote_secret) = match std::fs::read_to_string(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let default_body = "{\n  \"providers\": {}\n}\n";
                std::fs::create_dir_all(&home)?;
                std::fs::write(&path, default_body)?;
                (serde_json::json!({ "providers": {} }), None)
            }
            Err(err) => return Err(DaemonError::Io(err)),
            Ok(raw) => {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                let mut val: Value =
                    serde_json::from_str(stripped).map_err(|e| DaemonError::ConfigParse {
                        path: path.clone(),
                        message: e.to_string(),
                    })?;
                let secret = val
                    .as_object_mut()
                    .and_then(|obj| obj.remove("remote_secret"))
                    .and_then(|v| v.as_str().map(str::to_string))
                    .filter(|s| !s.is_empty());
                (val, secret)
            }
        };
        Ok(Self {
            home,
            config,
            remote_secret,
            ..Self::default()
        })
    }

    /// Writes `config` to `home`'s `config.json`, keeping the daemon's own
    /// `remote_secret` beside it.
    pub fn save_config(home: &Path, config: &Value) -> Result<(), DaemonError> {
        let path = RidePaths::new(home).config();
        let remote_secret = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                serde_json::from_str::<Value>(stripped).ok()
            })
            .and_then(|mut value| {
                value
                    .as_object_mut()
                    .and_then(|obj| obj.remove("remote_secret"))
            })
            .and_then(|secret| secret.as_str().map(str::to_string))
            .filter(|secret| !secret.is_empty());
        let mut value = config.clone();
        if let (Some(obj), Some(secret)) = (value.as_object_mut(), remote_secret) {
            obj.insert("remote_secret".into(), Value::String(secret));
        }
        let mut body = serde_json::to_string_pretty(&value)
            .map_err(|err| DaemonError::Wasm(err.to_string()))?;
        body.push('\n');
        std::fs::create_dir_all(home)?;
        std::fs::write(&path, body)?;
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(
        "ride daemon is already running{}; stop it first",
        .0.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
    )]
    AlreadyRunning(Option<u32>),

    #[error("invalid {}: {message}", .path.display())]
    ConfigParse { path: PathBuf, message: String },

    #[error("failed to bind {addr}: {message}")]
    Bind { addr: SocketAddr, message: String },

    #[error("wasm runtime error: {0}")]
    Wasm(String),
}

impl From<DaemonError> for BusError {
    fn from(err: DaemonError) -> Self {
        match err {
            DaemonError::ConfigParse { path, message } => {
                BusError::new("config_parse", message).with_detail(path.display().to_string())
            }
            DaemonError::Bind { addr, message } => {
                BusError::new("daemon_bind", message).with_detail(addr.to_string())
            }
            DaemonError::AlreadyRunning(pid) => {
                let message = format!(
                    "ride daemon is already running{}; stop it first",
                    pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
                );
                let failure = BusError::new("daemon_running", message);
                match pid {
                    Some(pid) => failure.with_detail(pid.to_string()),
                    None => failure,
                }
            }
            DaemonError::Wasm(message) => BusError::new("daemon_wasm", message),
            DaemonError::Io(source) => BusError::new("daemon_io", source.to_string()),
        }
    }
}

pub fn find_ride_std_wasm(home: Option<&Path>) -> Result<Vec<u8>, String> {
    let mut candidates = Vec::new();
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        candidates.push(PathBuf::from(explicit));
    }
    if let Some(home) = home {
        candidates.push(home.join("bundles/ride-std/ride_std.wasm"));
        candidates.push(home.join("bundle/kernel/ride_std.wasm"));
        candidates.push(home.join("modules/ride_std.wasm"));
    }
    let default_home = RidePaths::default();
    candidates.push(default_home.root().join("bundles/ride-std/ride_std.wasm"));
    candidates.push(default_home.root().join("bundle/kernel/ride_std.wasm"));
    candidates.push(default_home.root().join("modules/ride_std.wasm"));
    if let Some(workspace_root) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
    {
        candidates.push(workspace_root.join("target/wasm32-wasip2/release/ride_std.wasm"));
        candidates.push(workspace_root.join("target/wasm32-wasip2/debug/ride_std.wasm"));
    }
    for path in &candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Ok(bytes);
        }
    }
    Err(format!(
        "ride_std.wasm not found in any candidate path ({candidates:?}); run `cargo build --release -p ride-std --target wasm32-wasip2` first"
    ))
}

/// Cached process-wide bytes of `ride_std.wasm` so multiple `Daemon` and
/// `KernelClient` Wasm instances never re-read 12 MiB from disk.
pub fn ride_std_wasm_bytes(home: Option<&Path>) -> Result<&'static [u8], String> {
    static CACHED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    if let Some(bytes) = CACHED.get() {
        return Ok(bytes.as_slice());
    }
    let bytes = find_ride_std_wasm(home)?;
    Ok(CACHED.get_or_init(|| bytes).as_slice())
}

#[derive(Serialize, Deserialize)]
struct Holder {
    pid: u32,
    url: Option<String>,
}

/// Native daemon process claim and Wasm server host.
pub struct Daemon {
    /// Server handle is declared BEFORE `_claim` so dropping `Daemon` aborts the
    /// HTTP/Wasm server before releasing the `daemon.lock` file lock.
    server: HostedWasmServer,
    _claim: File,
    pub port: u16,
}

impl Daemon {
    pub async fn new(config: DaemonConfig) -> Result<Self, DaemonError> {
        let paths = RidePaths::new(config.home.clone());
        let claim = Self::acquire_claim(&paths)?;
        std::fs::create_dir_all(paths.root())?;

        let wasm_bytes = ride_std_wasm_bytes(Some(paths.root())).map_err(DaemonError::Wasm)?;
        let addr = SocketAddr::new(config.bind, config.port);
        let init_json = serde_json::to_vec(&serde_json::json!({
            "config": config,
            "machine_code": host_machine_code(),
            "host_os": std::env::consts::OS,
            "host_arch": std::env::consts::ARCH,
        }))
        .map_err(|e| DaemonError::Wasm(e.to_string()))?;

        let server = serve_wasm_daemon(&wasm_bytes, Frame::new("workspace.open", init_json), addr)
            .await
            .map_err(|err| {
                if err.starts_with("bind ") {
                    DaemonError::Bind { addr, message: err }
                } else {
                    DaemonError::Wasm(err)
                }
            })?;

        let port = server.port;
        Self::record(&paths.daemon_holder(), Some(&local_url(port)));
        Ok(Self {
            server,
            _claim: claim,
            port,
        })
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.server.orchestrator
    }

    pub fn running_url(paths: &RidePaths) -> Option<String> {
        if is_file_locked(&paths.daemon_lock()) {
            Self::read_holder(&paths.daemon_holder())?.url
        } else {
            None
        }
    }

    pub async fn embedded() -> Result<String, DaemonError> {
        Self::embedded_in(&RidePaths::default()).await
    }

    pub async fn embedded_in(paths: &RidePaths) -> Result<String, DaemonError> {
        static EMBEDDED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = EMBEDDED.lock().await;
        if let Some(url) = Self::running_url(paths) {
            return Ok(url);
        }
        let mut config = DaemonConfig::load(paths.root().to_path_buf())?;
        if let Some(port) = Self::last_port(paths) {
            config.port = port;
        }
        let started = match Self::new(config.clone()).await {
            Err(DaemonError::Bind { .. }) if config.port != DEFAULT_PORT => {
                Self::new(DaemonConfig {
                    port: DEFAULT_PORT,
                    ..config
                })
                .await
            }
            other => other,
        };
        match started {
            Ok(daemon) => {
                let url = local_url(daemon.port);
                std::mem::forget(daemon);
                Ok(url)
            }
            Err(DaemonError::AlreadyRunning(_)) => {
                if let Some(url) = Self::running_url(paths) {
                    return Ok(url);
                }
                Err(DaemonError::AlreadyRunning(None))
            }
            Err(err) => Err(err),
        }
    }

    fn last_port(paths: &RidePaths) -> Option<u16> {
        let url = Self::read_holder(&paths.daemon_holder())?.url?;
        url.rsplit_once(':')?.1.parse().ok()
    }

    fn acquire_claim(paths: &RidePaths) -> Result<File, DaemonError> {
        std::fs::create_dir_all(paths.root())?;
        match acquire_exclusive_lock(&paths.daemon_lock())? {
            Ok(claim) => {
                let _ = std::fs::remove_file(paths.daemon_holder());
                Ok(claim)
            }
            Err(()) => {
                let pid = Self::read_holder(&paths.daemon_holder()).map(|h| h.pid);
                Err(DaemonError::AlreadyRunning(pid))
            }
        }
    }

    fn record(path: &Path, url: Option<&str>) {
        let holder = Holder {
            pid: std::process::id(),
            url: url.map(str::to_string),
        };
        if let Ok(body) = serde_json::to_string(&holder) {
            let _ = std::fs::write(path, body);
        }
    }

    fn read_holder(path: &Path) -> Option<Holder> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }
}

#[derive(Clone)]
struct ServerState {
    orchestrator: Orchestrator,
    stopped: tokio::sync::watch::Receiver<()>,
    auth: AuthGate,
}

/// Binds an Axum TCP/WebSocket server on `bind` and routes all `/api/link`,
/// WebSocket upgrades (`"http.ws"`), and HTTP requests (`"http.handle"`) onto
/// `orchestrator`, authenticating every request at the socket boundary.
pub async fn serve_orchestrator_http(
    orchestrator: Orchestrator,
    bind: impl ToSocketAddrs,
    auth: AuthGate,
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
        auth,
    };
    let app = Router::new()
        .route(
            "/api/auth/challenge",
            axum::routing::post(handle_auth_challenge),
        )
        .route("/api/auth/token", axum::routing::post(handle_auth_token))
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

async fn handle_auth_challenge(State(state): State<ServerState>) -> Response {
    auth_reply_response(state.auth.handle_challenge())
}

async fn handle_auth_token(State(state): State<ServerState>, body: axum::body::Bytes) -> Response {
    auth_reply_response(state.auth.handle_token(&body))
}

fn auth_reply_response(reply: AuthReply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut headers = HeaderMap::new();
    for (k, v) in reply.headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            headers.insert(name, val);
        }
    }
    (status, headers, reply.body).into_response()
}

async fn handle_link_ws(
    State(state): State<ServerState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let headers: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    if let Err((status, reason)) = state.auth.authorize("GET", &headers) {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::UNAUTHORIZED);
        return (status, reason).into_response();
    }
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
    let auth = state.auth.clone();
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

    if let Err((status, reason)) = auth.authorize(&method, &headers) {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::UNAUTHORIZED);
        return (status, reason).into_response();
    }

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
                                            .call(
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
                            .call("http.ws.close", Frame::new(&conn_id, Vec::new()))
                            .await;
                        let _ = out.close().await;
                    });
            }
            Err(err) => return bus_error_to_response(&err),
        }
    }

    if method == "POST"
        && let Some(task_id) = path.strip_prefix("/api/exec/")
    {
        let task_id = task_id.to_string();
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
                    Err(err) => return bus_error_to_response(&err),
                }
            }
        }
        return match bus
            .call("http.exec.eof", Frame::new(&task_id, buffer))
            .await
        {
            Ok(resp) => exec_json_response(StatusCode::OK, &resp.body),
            Err(err) => bus_error_to_response(&err),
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
        Err(err) => bus_error_to_response(&err),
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

fn bus_error_to_response(err: &BusError) -> Response {
    let status = err
        .status()
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (
        status,
        headers,
        serde_json::to_vec(&serde_json::json!({ "error": err })).unwrap_or_default(),
    )
        .into_response()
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
