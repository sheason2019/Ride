//! Native OS, process, filesystem-lock, and WebSocket transport host
//! capabilities mounted on [`crate::Orchestrator`].
//!
//! Wasm modules (such as `ride_std.wasm`) run inside Wasmtime without direct
//! access to TCP sockets or child processes; outbound HTTP is mediated by the
//! `wasi:http` hooks. The kernel [`Bus`] bridges inbound Axum HTTP onto the
//! typed `WASI HTTP handler` and keeps WebSocket connections in the
//! [`ConnectionHub`], whose frames cross `ride-network` channels: a socket
//! frame the host reads opens a chain on its channel, and a guest that emits on
//! `egress` names the peer it wants written to.

use crate::auth::{AuthGate, AuthReply, ClientCredential};
pub use crate::socket::ClientSocket;
use crate::wasm::{
    BundleContext, BundleManifest, BusError, ModuleManifest, ModuleTarget, Orchestrator,
    WasmRuntime,
};
use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use fs2::FileExt;
use futures::SinkExt;
use futures::stream::{BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
#[cfg(not(ride_std_embedded_none))]
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// Maximum WebSocket frame/message size (1 GiB).
pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
pub const PING_EVERY: Duration = Duration::from_secs(10);
pub const QUIET_AFTER: Duration = Duration::from_secs(30);

// ---- Kernel-managed WebSocket connections ----

#[derive(Clone)]
pub struct ConnectionHub {
    state: Arc<Mutex<HubState>>,
    socket: ClientSocket,
    auth: Option<ClientCredential>,
    paths: Option<RidePaths>,
    uid: String,
    connect_id: String,
}

#[derive(Default)]
struct HubState {
    links: HashMap<String, mpsc::Sender<String>>,
    last_error: Option<BusError>,
    /// The dial that opened the current remote link. Telling it to stop is
    /// what lets `reconnect` close a link that went quiet on its own.
    link: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Frame {
    channel: String,
    source: String,
    value: String,
}

impl ConnectionHub {
    pub fn new(auth: Option<ClientCredential>, paths: Option<RidePaths>) -> Self {
        let connect_id: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(8)
            .collect();
        let machine_code = host_machine_code();
        Self {
            state: Arc::default(),
            socket: ClientSocket::new(),
            auth,
            paths,
            uid: format!("{machine_code}@{connect_id}"),
            connect_id,
        }
    }

    pub fn connect_id(&self) -> &str {
        &self.connect_id
    }

    /// The refusal the link dialer last heard, while no link is live: what a
    /// write failing now is refused with, so a caller hears the daemon's own
    /// answer instead of a transport timeout.
    pub fn last_error(&self) -> Option<BusError> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.links.is_empty().then(|| state.last_error.clone())?
    }

    /// Write `value` on `channel` to `to`, or to every live link when `to` is
    /// none. The envelope is what a client parses, so it stays one JSON object
    /// `{channel, source, value}` whatever carried it here.
    pub fn deliver(&self, to: Option<&str>, channel: &str, value: String) -> Result<(), BusError> {
        let frame = serde_json::to_string(&Frame {
            channel: channel.to_string(),
            source: self.uid.clone(),
            value,
        })
        .map_err(|e| BusError::internal(e.to_string()))?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match to {
            Some(uid) => {
                let tx = state
                    .links
                    .get(uid)
                    .ok_or_else(|| BusError::not_found(format!("connection {uid}")))?;
                tx.try_send(frame)
                    .map_err(|_| BusError::internal("connection send buffer full or closed"))
            }
            None => {
                if state.links.is_empty() {
                    return Err(state
                        .last_error
                        .clone()
                        .unwrap_or_else(|| BusError::new("unavailable", "no live connection")));
                }
                // A frame every link refuses went nowhere: say so, rather
                // than answer as if something took it and leave the caller
                // waiting on an answer no buffer held.
                if state
                    .links
                    .values()
                    .all(|tx| tx.try_send(frame.clone()).is_err())
                {
                    return Err(BusError::internal("connection send buffer full or closed"));
                }
                Ok(())
            }
        }
    }

    pub fn register(&self, uid: &str, egress: mpsc::Sender<String>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .links
            .insert(uid.to_string(), egress);
    }

    pub fn unregister(&self, uid: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .links
            .remove(uid);
    }

    /// The channel and sender a socket frame names, and its text; `None` for
    /// bytes that are not a frame this host writes.
    pub fn parse_frame(text: &str) -> Option<(String, String, String)> {
        let frame = serde_json::from_str::<Frame>(text).ok()?;
        Some((frame.channel, frame.source, frame.value))
    }

    /// Hand one frame off a socket to the chain its channel names.
    pub async fn take(bus: &crate::wasm::Bus, text: &str) {
        let Some((channel, peer, value)) = Self::parse_frame(text) else {
            return;
        };
        if let Err(err) = bus.deliver(&channel, &peer, value).await {
            eprintln!("warning: `{channel}` did not take a frame: {err}");
        }
    }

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

    pub async fn connect(
        &self,
        bus: &crate::wasm::Bus,
        url: &str,
    ) -> Result<tokio::sync::oneshot::Receiver<()>, BusError> {
        let url = if let Some(rest) = url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            url.to_string()
        };
        let url = url.as_str();
        let mut headers = vec![("x-ride-connect-uid".to_string(), self.uid.clone())];
        Self::authorize(&self.auth, &mut headers)?;
        // A released claim means the daemon that held this port is gone; its
        // socket may still linger, so raise the successor before dialing it.
        // Only for the daemon this home itself held: a home that never held
        // one is a guest of somebody else's daemon, and booting a daemon of
        // its own here would delay the dial — and its refusal — by seconds.
        if crate::host::is_loopback(url)
            && let Some(paths) = &self.paths
            && Daemon::running_url(paths).is_none()
            && Daemon::last_port(paths).is_some_and(|port| url.ends_with(&format!(":{port}")))
        {
            let _ = Daemon::embedded_in(paths).await;
        }
        let dial = self.socket.connect_ws(url, &headers).await;
        let dial = match dial {
            Ok(value) => Ok(value),
            Err((status, msg)) => {
                if status.is_none()
                    && crate::host::is_loopback(url)
                    && let Some(paths) = &self.paths
                {
                    let _ = Daemon::embedded_in(paths).await;
                    self.socket.connect_ws(url, &headers).await
                } else {
                    Err((status, msg))
                }
            }
        };
        let (mut inbound, egress) = dial.map_err(|(status, msg)| match status {
            Some(code) => BusError::new("http", msg).with_status(code),
            None => BusError::internal(msg),
        })?;
        self.register("remote", egress);
        let (drop_tx, drop_rx) = tokio::sync::oneshot::channel();
        // Held so `reconnect` can end a link that suspended itself.
        let (cut_tx, cut_rx) = tokio::sync::oneshot::channel::<()>();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).link = Some(cut_tx);
        let hub = self.clone();
        let bus = bus.clone();
        tokio::spawn(async move {
            let mut cut = std::pin::pin!(cut_rx);
            loop {
                tokio::select! {
                    frame = inbound.next() => match frame {
                        Some(Ok(text)) => ConnectionHub::take(&bus, &text).await,
                        _ => break,
                    },
                    _ = &mut cut => break,
                }
            }
            hub.unregister("remote");
            // A link that ends takes the readers it carried: each one is a
            // subscription on that link and has to open again on the next,
            // naming the version it holds. This is not only for a daemon that
            // is gone — a link that suspended itself ends the same way, and the
            // guest's LINK_GONE handling keeps the session-wide `rpc` reader.
            let _ = bus
                .deliver(crate::wasm::LINK_GONE_CHANNEL, &hub.uid, String::new())
                .await;
            let _ = drop_tx.send(());
        });
        Ok(drop_rx)
    }

    /// Redials the daemon, reopening what the old link carried. A suspended
    /// process returns to a link that never failed, so only the caller that
    /// knows it is running again can say so.
    pub fn reconnect(&self) {
        let cut = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .link
            .take();
        if let Some(cut) = cut {
            let _ = cut.send(());
        }
    }

    /// Keep a client-side link to the remote daemon alive, redialing on drop.
    pub fn spawn_remote(&self, bus: crate::wasm::Bus, url: String) {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut backoff = std::time::Duration::from_millis(250);
            loop {
                match hub.connect(&bus, &url).await {
                    Ok(drop_rx) => {
                        backoff = std::time::Duration::from_millis(250);
                        hub.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .last_error = None;
                        let _ = drop_rx.await;
                    }
                    Err(err) => {
                        // A refusal the daemon's gate gave — another key's
                        // token, an expired one — will be given again on every
                        // redial: keep it, but stop asking. The requests this
                        // client makes fail with that refusal, as the daemon
                        // answered, instead of retrying a door that is shut.
                        let refused = err.status().is_some_and(|code| (400..500).contains(&code));
                        hub.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .last_error = Some(err);
                        if refused {
                            return;
                        }
                    }
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(std::time::Duration::from_secs(5));
            }
        });
    }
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
            // SAFETY: `pid` is the process group this guard started and has
            // not yet given up; `killpg` takes no pointers and only signals it.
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

/// Streams the pipe as UTF-8 text chunks, carrying a split multi-byte char
/// over to the next read. Framing into lines and bounding the volume are the
/// caller's policy, not the host's.
fn pump_pipe(
    pipe: Option<impl AsyncRead + Unpin + Send + 'static>,
    stderr: bool,
    tx: mpsc::UnboundedSender<crate::wasm::process::ProcessEvent>,
) -> tokio::task::JoinHandle<()> {
    use crate::wasm::process::ProcessEvent;
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else { return };
        let emit = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes).into_owned();
            if !text.is_empty() {
                let _ = tx.send(if stderr {
                    ProcessEvent::Stderr(text)
                } else {
                    ProcessEvent::Stdout(text)
                });
            }
        };
        let mut buf = [0u8; 4096];
        let mut pending = Vec::new();
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    let end = match std::str::from_utf8(&pending) {
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        _ => pending.len(),
                    };
                    emit(&pending[..end]);
                    pending.drain(..end);
                }
            }
        }
        if !pending.is_empty() {
            emit(&pending);
        }
    })
}

fn pump_stdin<S>(mut stdin: tokio::process::ChildStdin, mut lines: S) -> tokio::task::JoinHandle<()>
where
    S: futures::Stream<Item = String> + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        while let Some(line) = lines.next().await {
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdin.write_all(b"\n").await.is_err() {
                break;
            }
            if stdin.flush().await.is_err() {
                break;
            }
        }
    })
}

pub fn spawn_process<S>(
    req: crate::wasm::process::SpawnRequest,
    stdin: Option<S>,
) -> Result<BoxStream<'static, Result<crate::wasm::process::ProcessEvent, BusError>>, BusError>
where
    S: futures::Stream<Item = String> + Unpin + Send + 'static,
{
    use crate::wasm::process::ProcessEvent;
    let mut cmd = tokio::process::Command::new(&req.command);
    cmd.args(&req.args);
    // The process leads its own group, so a kill reaches the grandchildren a
    // wrapper (npx, uvx, a script) spawned, not just the direct child.
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.envs(req.env);
    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|err| BusError::internal(format!("spawn `{}`: {err}", req.command)))?;
    let stdin_task = match stdin {
        Some(stream) => {
            let stdin = child.stdin.take().ok_or_else(|| {
                BusError::internal(format!("process `{}` has no stdin", req.command))
            })?;
            Some(pump_stdin(stdin, stream))
        }
        None => None,
    };
    let stdin_abort = stdin_task.map(|task| task.abort_handle());

    let (tx, mut rx) = mpsc::unbounded_channel::<ProcessEvent>();
    let mut out_task = pump_pipe(child.stdout.take(), false, tx.clone());
    let mut err_task = pump_pipe(child.stderr.take(), true, tx.clone());
    let out_abort = out_task.abort_handle();
    let err_abort = err_task.abort_handle();
    let abort = tokio::spawn(async move {
        let mut group = ProcessGroup(child.id());
        let code = match child.wait().await {
            Ok(status) => status.code().unwrap_or(-1),
            Err(err) => {
                let _ = tx.send(ProcessEvent::Stderr(format!("wait failed: {err}")));
                -1
            }
        };
        group.0 = None;
        // Bound the post-exit drain: a child still holding the pipe must not
        // stall the exit we already know.
        if tokio::time::timeout(Duration::from_millis(500), async {
            let _ = tokio::join!(&mut out_task, &mut err_task);
        })
        .await
        .is_err()
        {
            out_task.abort();
            err_task.abort();
        }
        let _ = tx.send(ProcessEvent::Exit(code));
    })
    .abort_handle();

    struct ProcessGuard {
        abort: tokio::task::AbortHandle,
        out: tokio::task::AbortHandle,
        err: tokio::task::AbortHandle,
        stdin: Option<tokio::task::AbortHandle>,
    }
    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            // A dropped JoinHandle does not cancel its task: the pumps are
            // aborted here too, or a grandchild holding the pipe would keep
            // them reading long after the stream is gone.
            self.abort.abort();
            self.out.abort();
            self.err.abort();
            if let Some(stdin) = &self.stdin {
                stdin.abort();
            }
        }
    }
    let guard = ProcessGuard {
        abort,
        out: out_abort,
        err: err_abort,
        stdin: stdin_abort,
    };
    let stream = async_stream::stream! {
        let _guard = guard;
        while let Some(event) = rx.recv().await {
            yield Ok(event);
        }
    };
    Ok(stream.boxed())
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

/// Boots `wasm_bytes` onto a fresh [`Orchestrator`], calls the typed
/// `workspace.open` export, and starts serving HTTP + WebSocket on `bind`.
pub async fn serve_wasm_daemon(
    wasm_bytes: &[u8],
    mut init: crate::std_bindings::WorkspaceOpenContext,
    bind: SocketAddr,
) -> Result<HostedWasmServer, String> {
    let mut config: Value = serde_json::from_str(&init.config_json)
        .map_err(|err| format!("workspace.open init: {err}"))?;
    let home = config["home"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| RidePaths::default().root().to_path_buf());
    let paths = RidePaths::new(home);
    let bundle = ride_std_bundle()?;
    init.bundle_host_dir = paths.bundle_sandbox(&bundle.name).display().to_string();
    let auth = AuthGate::open(&paths).map_err(|err| err.to_string())?;
    auth.admit(config["remote_secret"].as_str().map(str::to_string))
        .map_err(|err| err.to_string())?;
    if let Some(object) = config.as_object_mut() {
        object.remove("remote_secret");
    }
    init.config_json = serde_json::to_string(&config).map_err(|err| err.to_string())?;
    // Which engine these bytes are, from the pairs the caller put in the open
    // context. `Daemon::new` fills them from the engine it chose; a test that
    // boots directly may leave them out, and then the instance simply names no
    // engine — better than naming the wrong one.
    let engine = engine_identity_from_state(&init.state);
    let orchestrator = boot_wasm_orchestrator(wasm_bytes, &paths, auth.clone(), engine)?;
    orchestrator
        .bus()
        .slice_call::<_, crate::std_bindings::WorkspaceOpenContext>(
            "ride-std::core::workspace-open",
            &init,
        )
        .await
        .map(drop)
        .map_err(|e| e.to_string())?;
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

fn ride_std_bundle() -> Result<BundleManifest, String> {
    BundleManifest::parse(RIDE_STD_BUNDLE)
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

/// Boots an [`Orchestrator`] hosting `wasm_bytes` with typed host capabilities.
///
/// `engine` says which engine those bytes are. It travels on the context rather
/// than being looked up again when someone asks, because a swap replaces the
/// engine under a running daemon: the outgoing instance must go on answering
/// with what it is.
pub fn boot_wasm_orchestrator(
    wasm_bytes: &[u8],
    paths: &RidePaths,
    auth: AuthGate,
    engine: Option<crate::wasm::EngineIdentity>,
) -> Result<Orchestrator, String> {
    let manifest = ride_std_bundle()?;
    let module = bundle_module(&manifest, ModuleTarget::Kernel, "ride-std")?.clone();
    let mut context = BundleContext::new(
        manifest.name.clone(),
        paths.bundle_sandbox(&manifest.name),
        manifest.permissions.clone(),
    )
    .with_auth(auth.clone())
    .with_paths((*paths).clone());
    if let Some(engine) = engine {
        context = context.with_engine(engine);
    }
    let wasm = global_wasm_runtime()?;
    let prepared = wasm.prepare_module(module, context, wasm_bytes)?;
    let loader = Arc::new(crate::bundle::ModuleLoader::new(
        crate::bundle::LoaderContext::new(wasm.clone(), paths.clone(), ModuleTarget::Kernel),
    ));
    let orchestrator = Orchestrator::new()
        .with_module(prepared)
        .with_loader(loader.clone());
    loader.mount_installed(&orchestrator)?;
    Ok(orchestrator)
}

/// Boots a `ModuleTarget::Client` [`Orchestrator`] hosting `wasm_bytes`.
pub fn boot_client_orchestrator(
    wasm_bytes: &[u8],
    paths: &RidePaths,
    credential: ClientCredential,
    allow_takeover: bool,
    remote_url: Option<String>,
) -> Result<Orchestrator, String> {
    let manifest = ride_std_bundle()?;
    let module = bundle_module(&manifest, ModuleTarget::Client, "ride-std-client")?.clone();
    let context = BundleContext::new(
        manifest.name.clone(),
        paths.bundle_sandbox(&manifest.name),
        manifest.permissions.clone(),
    )
    .with_client_auth(credential.clone())
    .with_paths(paths.clone())
    .with_embedded_takeover(allow_takeover);
    let context = match remote_url {
        Some(url) => context.with_remote_url(url),
        None => context,
    };
    let wasm = global_wasm_runtime()?;
    let prepared = wasm.prepare_module(module, context, wasm_bytes)?;
    // No install surface on the client side: P3 installs code bundles into the
    // daemon, and a client reaches them over its socket. That is also why this
    // boot never scans a `bundles/` directory — and why the one synchronous
    // entry point into the install surface is the kernel boot below.
    Ok(Orchestrator::for_client().with_module(prepared))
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
        Some([10, ..] | [192, 168, ..]) => true,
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

/// The component this build carries inside it, inflated: what a shipped
/// binary runs, with no file to find beside it. None for a build that had no
/// component to embed, which reads one off disk instead.
fn embedded_ride_std_wasm() -> Option<&'static [u8]> {
    #[cfg(ride_std_embedded_none)]
    {
        None
    }
    #[cfg(not(ride_std_embedded_none))]
    {
        static INFLATED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        Some(
            INFLATED
                .get_or_init(|| {
                    let gzipped = include_bytes!(env!("RIDE_STD_WASM_EMBEDDED"));
                    let mut bytes = Vec::new();
                    flate2::read::GzDecoder::new(&gzipped[..])
                        .read_to_end(&mut bytes)
                        .expect("the embedded component inflates");
                    bytes
                })
                .as_slice(),
        )
    }
}

/// Where an engine someone installed into `home` lives. It is the same
/// `code/` directory every installed bundle unpacks into — an engine is an
/// ordinary code bundle — so installing one writes the file this reads.
/// `pub(crate)` because `/api/version` checks it too: the running source and
/// this file are the two halves of "did my install take".
pub(crate) fn installed_ride_std(home: &Path) -> PathBuf {
    home.join("bundles/ride-std/code/ride_std.wasm")
}

/// Every place an engine could be, in the order that decides which one runs.
///
/// The order is the whole of what makes `ride-std` replaceable. An engine
/// installed into the home wins over the one this binary carries, because
/// otherwise "install a new engine" would mean nothing: the binary would go on
/// running the copy it was built with. The embedded copy is the fallback — a
/// shipped binary must still start on a machine that never installed one, and
/// deleting `bundles/ride-std/` is the way back to it. `RIDE_STD_WASM` outranks
/// both: it names one exact file, which is what a developer measuring a fresh
/// build means, so it is not a guess to be overruled.
fn engine_candidates(home: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    // Only the bundle slot is an install somebody asked for. The older layouts
    // are a tree that predates bundles, and calling those "installed" would
    // tell a client to look where the install surface does not write.
    for root in [
        home.map(Path::to_path_buf),
        Some(RidePaths::default().root().to_path_buf()),
    ]
    .into_iter()
    .flatten()
    {
        candidates.push((installed_ride_std(&root), "installed"));
    }
    for root in [
        home.map(Path::to_path_buf),
        Some(RidePaths::default().root().to_path_buf()),
    ]
    .into_iter()
    .flatten()
    {
        candidates.push((root.join("bundle/kernel/ride_std.wasm"), "override"));
        candidates.push((root.join("modules/ride_std.wasm"), "override"));
    }
    if let Some(workspace_root) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
    {
        candidates.push((
            workspace_root.join("target/wasm32-wasip2/release/ride_std.wasm"),
            "override",
        ));
        candidates.push((
            workspace_root.join("target/wasm32-wasip2/debug/ride_std.wasm"),
            "override",
        ));
    }
    candidates
}

/// An engine and where it came from: what a boot has to know to say which one
/// it is running, not just what bytes it handed the runtime.
pub struct Engine {
    pub bytes: Vec<u8>,
    /// `installed`, `embedded`, or `override` — the same words the report
    /// spells, so the two cannot drift apart.
    pub source: &'static str,
    /// The file it was read from, empty for the embedded copy.
    pub path: String,
}

pub fn find_ride_std_wasm(home: Option<&Path>) -> Result<Vec<u8>, String> {
    find_engine(home).map(|engine| engine.bytes)
}

/// Which engine to run, and where it came from.
pub fn find_engine(home: Option<&Path>) -> Result<Engine, String> {
    // `RIDE_STD_WASM` outranks everything: it names one exact file, which is
    // what a developer measuring a fresh build means. A name that points at
    // nothing is a typo, so it fails here rather than quietly running another
    // engine the caller did not ask for.
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        let path = PathBuf::from(explicit);
        return match std::fs::read(&path) {
            Ok(bytes) => Ok(Engine {
                bytes,
                source: "override",
                path: path.display().to_string(),
            }),
            Err(err) => Err(format!("RIDE_STD_WASM names {}: {err}", path.display())),
        };
    }
    for (path, source) in engine_candidates(home) {
        if let Ok(bytes) = std::fs::read(&path) {
            return Ok(Engine {
                bytes,
                source,
                path: path.display().to_string(),
            });
        }
    }
    if let Some(bytes) = embedded_ride_std_wasm() {
        return Ok(Engine {
            bytes: bytes.to_vec(),
            source: "embedded",
            path: String::new(),
        });
    }
    Err("ride_std.wasm not found on disk and this build carries none; run `cargo build --release -p ride-std --target wasm32-wasip2` first".to_string())
}

/// Locate the ride-std lib-test harness (a wasm command component) produced by
/// `cargo test -p ride-std --lib --target wasm32-wasip2 --no-run`, so a native
/// runner can host it and execute the suite inside wasmtime.
pub fn find_ride_std_test_harness() -> Result<Vec<u8>, String> {
    if let Some(explicit) = std::env::var_os("RIDE_STD_TEST_WASM") {
        return std::fs::read(explicit).map_err(|e| format!("RIDE_STD_TEST_WASM: {e}"));
    }
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("CARGO_TARGET_DIR") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(workspace_root) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
    {
        roots.push(workspace_root.join("target"));
        // In a worktree the shared target lives in the main checkout, two
        // levels up (.worktrees/<task> -> repo root).
        if let Some(main_root) = workspace_root.parent().and_then(Path::parent) {
            roots.push(main_root.join("target"));
        }
    }
    let mut candidates = Vec::new();
    for root in &roots {
        for profile in ["debug", "release"] {
            let build_dir = root.join("wasm32-wasip2").join(profile).join("build");
            let Ok(entries) = std::fs::read_dir(&build_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if !entry.file_name().to_string_lossy().starts_with("ride-std") {
                    continue;
                }
                // build/ride-std/<hash>/out/ride_std-<hash>.wasm
                let Ok(hashes) = std::fs::read_dir(entry.path()) else {
                    continue;
                };
                for hash_dir in hashes.flatten() {
                    let Ok(files) = std::fs::read_dir(hash_dir.path().join("out")) else {
                        continue;
                    };
                    for file in files.flatten() {
                        let name = file.file_name().to_string_lossy().to_string();
                        if name.starts_with("ride_std-") && name.ends_with(".wasm") {
                            candidates.push(file.path());
                        }
                    }
                }
            }
        }
    }
    candidates.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    if let Some(path) = candidates.last()
        && let Ok(bytes) = std::fs::read(path)
    {
        return Ok(bytes);
    }
    Err(format!(
        "ride-std test harness not found (candidates: {candidates:?}); run `cargo test -p ride-std --lib --target wasm32-wasip2 --no-run` first"
    ))
}

/// Cached process-wide engine: the bytes, and which copy they are.
///
/// The cache is what keeps several `Daemon` and `KernelClient` instances from
/// re-reading 12 MiB each. It is also why a daemon cannot be talked into a
/// different engine while it runs: the first reader decides what this process
/// executes, and a later install takes effect on the next boot. That is the
/// intended shape — "install a new engine" means "put it where the next boot
/// finds it", and a swap of the running one is the install surface's job, not
/// the loader's.
pub fn ride_std_engine(home: Option<&Path>) -> Result<&'static Engine, String> {
    static CACHED: std::sync::OnceLock<Result<Engine, String>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| find_engine(home))
        .as_ref()
        .map_err(Clone::clone)
}

pub fn ride_std_wasm_bytes(home: Option<&Path>) -> Result<&'static [u8], String> {
    ride_std_engine(home).map(|engine| engine.bytes.as_slice())
}

/// The engine identity carried in an open context's `state` bag, when the
/// caller put one there.
fn engine_identity_from_state(state: &[(String, String)]) -> Option<crate::wasm::EngineIdentity> {
    let read = |key: &str| {
        state
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    // The source is what makes an identity: a kernel too old to name one, or a
    // caller that filled no state, leaves it out. Path is optional detail.
    Some(crate::wasm::EngineIdentity {
        source: read("engine.source")?,
        path: read("engine.path").unwrap_or_default(),
    })
}

/// The `(key, value)` pairs that name the engine in the open context, for
/// `engine_identity_from_state` to read back on the far side of the guest
/// boundary. Kept as strings on purpose: the bag is a list of string pairs,
/// and a typed channel would make every future field a WIT contract change.
fn engine_state(engine: &Engine) -> Vec<(String, String)> {
    vec![
        ("engine.source".to_string(), engine.source.to_string()),
        ("engine.path".to_string(), engine.path.clone()),
    ]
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

        let engine = ride_std_engine(Some(paths.root())).map_err(DaemonError::Wasm)?;
        let wasm_bytes = engine.bytes.as_slice();
        let addr = SocketAddr::new(config.bind, config.port);
        let init = crate::std_bindings::WorkspaceOpenContext {
            // Which engine this process runs, told to the guest so it can be
            // asked: the guest cannot read its own component, and "which
            // version am I" has to be answerable from outside.
            state: engine_state(engine),
            config_json: serde_json::to_string(&config)
                .map_err(|e| DaemonError::Wasm(e.to_string()))?,
            bundle_host_dir: String::new(),
            machine_code: host_machine_code(),
            host_os: std::env::consts::OS.to_string(),
            host_arch: std::env::consts::ARCH.to_string(),
        };

        let server = serve_wasm_daemon(wasm_bytes, init, addr)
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
        // The daemon that just let go of the claim may still hold the port for
        // a moment while its server task winds down; wait for it to release
        // before booting a successor, so the retry stays cheap.
        if config.port != 0 {
            let mut waited = std::time::Duration::ZERO;
            while waited < std::time::Duration::from_secs(5) {
                match tokio::net::TcpListener::bind((config.bind, config.port)).await {
                    Ok(probe) => {
                        drop(probe);
                        break;
                    }
                    Err(_) => {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        waited += std::time::Duration::from_millis(50);
                    }
                }
            }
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

/// Binds an Axum TCP/WebSocket server on `bind` and routes every HTTP request
/// and WebSocket upgrade through the typed WASI HTTP handler and the
/// connection hub, authenticating at the socket boundary.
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
    // The bundle door is the kernel's own: its routes ride the same server
    // and the same auth gate as everything else here.
    let bundle_routes = crate::bundle::http::routes(orchestrator.clone(), auth.clone());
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
        .fallback(handle_bus_request)
        .with_state(state)
        .merge(bundle_routes);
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

async fn handle_bus_request(State(state): State<ServerState>, req: Request<Body>) -> Response {
    let auth = state.auth.clone();
    let orchestrator = state.orchestrator;
    let mut stopped = state.stopped;
    let mut parts = req.into_parts().0;
    let method = parts.method.as_str().to_string();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();

    if let Err((status, reason)) = auth.authorize(&method, &headers) {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::UNAUTHORIZED);
        return (status, reason).into_response();
    }

    if let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut parts, &orchestrator).await {
        let Some(hub) = orchestrator.connections() else {
            return (StatusCode::SERVICE_UNAVAILABLE, "connections not ready").into_response();
        };
        let Some(uid) = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-ride-connect-uid"))
            .map(|(_, value)| value.clone())
        else {
            return (StatusCode::BAD_REQUEST, "missing x-ride-connect-uid").into_response();
        };
        let (egress_tx, mut egress_rx) = mpsc::channel::<String>(256);
        hub.register(&uid, egress_tx);
        let hub_cleanup = hub;
        let inbound_bus = orchestrator.bus();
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
                        Some(text) = egress_rx.recv() => {
                            if out.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        incoming = input.next() => {
                            let Some(Ok(msg)) = incoming else { break };
                            heard = Instant::now();
                            if let Message::Text(text) = msg {
                                let bus = inbound_bus.clone();
                                tokio::spawn(async move {
                                    ConnectionHub::take(&bus, &text).await;
                                });
                            } else if matches!(msg, Message::Close(_)) {
                                break;
                            }
                        }
                    }
                }
                hub_cleanup.unregister(&uid);
                let _ = out.close().await;
                let _ = inbound_bus
                    .deliver(crate::wasm::LINK_GONE_CHANNEL, &uid, String::new())
                    .await;
            });
    }

    (StatusCode::NOT_FOUND, "not found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasm::process::{ProcessEvent, SpawnRequest};

    fn request(command: &str, args: &[&str]) -> SpawnRequest {
        SpawnRequest {
            command: command.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: Vec::new(),
            cwd: None,
        }
    }

    #[tokio::test]
    async fn a_spawned_process_answers_on_its_stdin() {
        let mut stream = spawn_process(
            request("cat", &[]),
            Some(futures::stream::iter(vec!["ping".to_string()])),
        )
        .expect("cat spawns");
        let mut echoed = String::new();
        let mut exit = None;
        while let Some(event) = stream.next().await {
            match event.expect("no error") {
                ProcessEvent::Stdout(text) => echoed.push_str(&text),
                ProcessEvent::Exit(code) => exit = Some(code),
                _ => {}
            }
        }
        assert!(echoed.contains("ping"));
        assert_eq!(exit, Some(0));
    }

    #[tokio::test]
    async fn streams_output_raw_without_framing() {
        let mut stream = spawn_process(
            request("sh", &["-c", "printf 'a\\r\\n\\r\\nb\\n'"]),
            None::<futures::stream::Empty<String>>,
        )
        .expect("sh spawns");
        let mut output = String::new();
        while let Some(event) = stream.next().await {
            if let Ok(ProcessEvent::Stdout(text)) = event {
                output.push_str(&text);
            }
        }
        assert_eq!(output, "a\r\n\r\nb\n");
    }

    #[tokio::test]
    async fn a_finished_process_ends_its_stream() {
        let mut stream = spawn_process(
            request("printf", &["ok"]),
            None::<futures::stream::Empty<String>>,
        )
        .expect("shell spawns");
        let mut exit = None;
        while let Some(event) = stream.next().await {
            if let Ok(ProcessEvent::Exit(code)) = event {
                exit = Some(code);
            }
        }
        assert_eq!(exit, Some(0));
    }
}
