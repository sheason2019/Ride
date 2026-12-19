//! The connection hub: every WebSocket this process dials as a client or
//! admits as a daemon, and the bookkeeping that keeps them apart.
//!
//! [`ConnectionHub`] is one process's set of links. Each link carries a
//! generation number (`conn_id`): a second registration for the same peer
//! supersedes the first — the old socket is cancelled on the spot, and only a
//! registration that is still the newest may take itself off the table — so a
//! redial can never have its cleanup undone by the corpse of the link it
//! replaced, and a handshake that never completed leaves no entry behind.
//!
//! A link may also declare a machine ([`MachineIdentity`], in the
//! `x-ride-machine` header); the hub keeps what it declared and announces its
//! arrival and departure as the built-in events `ride-kernel::machine::join`
//! and `ride-kernel::machine::leave`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use tokio::sync::mpsc;

use crate::auth::ClientCredential;
use crate::host::RidePaths;
use crate::runtime::KernelRuntime;
pub use crate::socket::ClientSocket;
use crate::wasm::{KernelError, Orchestrator};

/// Maximum WebSocket frame/message size (1 GiB).
pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
/// How long the dialer waits for a handshake before the peer counts as gone.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a write half may take with one frame before the socket counts as
/// dead. Both ends spell the same patience, so neither mourns a link the
/// other still feeds.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
pub const PING_EVERY: Duration = Duration::from_secs(10);
pub const QUIET_AFTER: Duration = Duration::from_secs(30);

/// The header a client names itself with on the dial, and what a daemon keys
/// its links by — and the header a daemon answers the dial with, naming
/// itself, so the client keys its one link the same way.
pub(crate) const CONNECT_UID_HEADER: &str = "x-ride-connect-uid";
/// The header a dialing kernel declares its machine in, so the daemon's hub
/// can announce `ride-kernel::machine::join` with more than a name. Optional:
/// a link that declares none is a client, not a machine.
const MACHINE_HEADER: &str = "x-ride-machine";

/// What a machine says of itself where one of its links opens: the same host
/// facts its own `sys::env` gives its guests, read by the dialer and carried
/// to the daemon. Form-encoded on the wire — a header value is ASCII, and a
/// cwd need not be.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MachineIdentity {
    pub machine_code: String,
    pub cwd: String,
    pub os: String,
    pub arch: String,
}

impl MachineIdentity {
    /// This host, as its own kernel knows it.
    pub fn local() -> Self {
        Self {
            machine_code: crate::host::host_machine_code(),
            cwd: crate::host::host_working_dir(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
        }
    }

    /// The identity as the dial's header carries it.
    pub fn header(&self) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("machine", &self.machine_code)
            .append_pair("cwd", &self.cwd)
            .append_pair("os", &self.os)
            .append_pair("arch", &self.arch)
            .finish()
    }

    fn parse(text: &str) -> Option<Self> {
        let mut fields = HashMap::new();
        for (key, value) in url::form_urlencoded::parse(text.as_bytes()) {
            fields.insert(key.into_owned(), value.into_owned());
        }
        Some(Self {
            machine_code: fields.remove("machine")?,
            cwd: fields.remove("cwd")?,
            os: fields.remove("os")?,
            arch: fields.remove("arch")?,
        })
    }
}

#[derive(Clone)]
pub struct ConnectionHub {
    state: Arc<Mutex<HubState>>,
    socket: ClientSocket,
    auth: Option<ClientCredential>,
    paths: Option<RidePaths>,
    uid: String,
    connect_id: String,
}

/// One live link: where its frames go, which generation it is, and how to end
/// it from the outside.
struct LinkEntry {
    conn_id: u64,
    egress: mpsc::Sender<String>,
    /// What the peer declared itself to be on the dial, when it did.
    identity: Option<MachineIdentity>,
    /// Firing it ends the link at once: a newer registration for the same
    /// peer taking its place, or a slow link being evicted so its peer
    /// redials instead of lingering half-alive.
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Default)]
struct HubState {
    next_conn_id: u64,
    links: HashMap<String, LinkEntry>,
    last_error: Option<KernelError>,
    /// What `reconnect` taps to break a dial or a backoff short (the remote
    /// loop listens for it in `spawn_remote`).
    wake_reconnect: Option<Arc<tokio::sync::Notify>>,
    /// The cancellation of the live link, or of the dial opening it: what
    /// `reconnect` sends on to end a link that went quiet on its own.
    active_cancel: Option<tokio::sync::oneshot::Sender<()>>,
    /// The keep-alive redialer's abort handle, so a dropped client does not
    /// leave it dialing for nobody.
    remote_task: Option<tokio::task::AbortHandle>,
    closed: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Frame {
    channel: String,
    source: String,
    value: String,
}

impl ConnectionHub {
    pub(crate) fn fresh_uid() -> (String, String) {
        let connect_id: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(8)
            .collect();
        let machine_code = crate::host::host_machine_code();
        (format!("{machine_code}@{connect_id}"), connect_id)
    }

    pub(crate) fn ws_url(url: &str) -> String {
        let url = url.trim_end_matches('/');
        if let Some(rest) = url.strip_prefix("https://") {
            format!("wss://{rest}/")
        } else if let Some(rest) = url.strip_prefix("http://") {
            format!("ws://{rest}/")
        } else if url.starts_with("ws://") || url.starts_with("wss://") {
            format!("{url}/")
        } else {
            format!("ws://{url}/")
        }
    }

    pub(crate) fn encode_frame(
        channel: &str,
        source: &str,
        value: &str,
    ) -> Result<String, KernelError> {
        serde_json::to_string(&Frame {
            channel: channel.to_string(),
            source: source.to_string(),
            value: value.to_string(),
        })
        .map_err(|e| KernelError::internal(e.to_string()))
    }

    pub fn new(auth: Option<ClientCredential>, paths: Option<RidePaths>) -> Self {
        Self::new_with_connect_id(auth, paths, None)
    }

    pub fn new_with_connect_id(
        auth: Option<ClientCredential>,
        paths: Option<RidePaths>,
        connect_id: Option<String>,
    ) -> Self {
        let (uid, connect_id) = match connect_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            Some(cid) => {
                let machine_code = crate::host::host_machine_code();
                (format!("{machine_code}@{cid}"), cid)
            }
            None => Self::fresh_uid(),
        };
        Self {
            state: Arc::new(Mutex::new(HubState {
                wake_reconnect: Some(Arc::new(tokio::sync::Notify::new())),
                ..HubState::default()
            })),
            socket: ClientSocket::new(),
            auth,
            paths,
            uid,
            connect_id,
        }
    }

    pub(crate) fn connected_machines(&self) -> Vec<(String, MachineIdentity)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .links
            .iter()
            .filter_map(|(uid, entry)| {
                entry
                    .identity
                    .as_ref()
                    .map(|identity| (uid.clone(), identity.clone()))
            })
            .collect()
    }

    pub fn connect_id(&self) -> &str {
        &self.connect_id
    }

    /// The refusal the link dialer last heard, while no link is live: what a
    /// write failing now is refused with, so a caller hears the daemon's own
    /// answer instead of a transport timeout.
    pub fn last_error(&self) -> Option<KernelError> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.links.is_empty().then(|| state.last_error.clone())?
    }

    /// Write `value` on `channel` to `to`, or to every live link when `to` is
    /// none. The envelope is what a client parses, so it stays one JSON object
    /// `{channel, source, value}` whatever carried it here.
    ///
    /// A link that refuses the frame is evicted on the spot — removed and
    /// cancelled, so its peer redials — instead of staying registered and
    /// letting every frame after the first silently die in a full buffer.
    pub fn deliver(
        &self,
        to: Option<&str>,
        channel: &str,
        value: String,
    ) -> Result<(), KernelError> {
        let frame = Self::encode_frame(channel, &self.uid, &value)?;
        let mut cancelled = Vec::new();
        let outcome = self.write_frame(to, frame, &mut cancelled);
        // Cancels fire with the lock long gone: a cancellation that ends a
        // link whose task then touches the hub cannot deadlock on it.
        for cancel in cancelled.into_iter().flatten() {
            let _ = cancel.send(());
        }
        outcome
    }

    /// The write under the lock, collecting the cancels of the links it
    /// evicts; the caller fires them once the lock is theirs no more.
    fn write_frame(
        &self,
        to: Option<&str>,
        frame: String,
        cancelled: &mut Vec<Option<tokio::sync::oneshot::Sender<()>>>,
    ) -> Result<(), KernelError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match to {
            Some(uid) => {
                let Some(entry) = state.links.get_mut(uid) else {
                    return Err(KernelError::not_found(format!("connection {uid}")));
                };
                if entry.egress.try_send(frame).is_err() {
                    if let Some(entry) = state.links.remove(uid) {
                        cancelled.push(entry.cancel);
                    }
                    return Err(KernelError::internal(
                        "connection send buffer full or closed",
                    ));
                }
                Ok(())
            }
            None => {
                if state.links.is_empty() {
                    return Err(state.last_error.clone().unwrap_or_else(|| {
                        KernelError::Unavailable("no live connection".to_string())
                    }));
                }
                // A frame every link refuses went nowhere: say so, rather than
                // answer as if something took it and leave the caller waiting
                // on an answer no buffer held.
                let refused: Vec<String> = state
                    .links
                    .iter()
                    .filter(|(_, entry)| entry.egress.try_send(frame.clone()).is_err())
                    .map(|(uid, _)| uid.clone())
                    .collect();
                let none_took_it = refused.len() == state.links.len();
                for uid in refused {
                    if let Some(entry) = state.links.remove(&uid) {
                        cancelled.push(entry.cancel);
                    }
                }
                if none_took_it {
                    Err(KernelError::internal(
                        "connection send buffer full or closed",
                    ))
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Admit a link as this peer's newest generation. A link already held for
    /// `uid` is cancelled at once — the newcomer takes the peer over, and the
    /// old socket stops rather than racing it for the peer's frames. Returns
    /// the generation, which `unregister` asks for later.
    pub(crate) fn register(
        &self,
        uid: &str,
        identity: Option<MachineIdentity>,
        egress: mpsc::Sender<String>,
        cancel: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> u64 {
        let (conn_id, superseded) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.next_conn_id += 1;
            let entry = LinkEntry {
                conn_id: state.next_conn_id,
                egress,
                identity,
                cancel,
            };
            let superseded = state
                .links
                .insert(uid.to_string(), entry)
                .map(|old| old.cancel);
            (state.next_conn_id, superseded)
        };
        // The old link dies out here, lock-free: its task may come back to
        // this hub to unregister itself, and must find the lock waiting.
        if let Some(cancel) = superseded.flatten() {
            let _ = cancel.send(());
        }
        conn_id
    }

    /// Take this generation of `uid`'s link off the table, handing back what it
    /// declared itself to be. A generation that a newer registration replaced
    /// has nothing to take: the answer is `None`, and a caller that announces
    /// a goodbye only on `Some` stays quiet about a link the peer has already
    /// superseded.
    fn unregister(&self, uid: &str, conn_id: u64) -> Option<LinkEntry> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.links.get(uid) {
            Some(entry) if entry.conn_id == conn_id => state.links.remove(uid),
            _ => None,
        }
    }

    /// End every link and stop every task this hub keeps: the client that
    /// owned them is gone, and nothing reads what they carry any more.
    pub fn shutdown(&self) {
        let mut cancelled = Vec::new();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            if let Some(task) = state.remote_task.take() {
                task.abort();
            }
            if let Some(cancel) = state.active_cancel.take() {
                cancelled.push(Some(cancel));
            }
            cancelled.extend(state.links.drain().map(|(_, entry)| entry.cancel));
        }
        for cancel in cancelled.into_iter().flatten() {
            let _ = cancel.send(());
        }
    }

    /// The channel and sender a socket frame names, and its text; `None` for
    /// bytes that are not a frame this host writes.
    pub fn parse_frame(text: &str) -> Option<(String, String, String)> {
        let frame = serde_json::from_str::<Frame>(text).ok()?;
        Some((frame.channel, frame.source, frame.value))
    }

    /// Hand one frame off a socket to its target host handler or guest channel.
    pub async fn take(bus: &crate::wasm::Bus, text: &str) {
        let Some((channel, peer, value)) = Self::parse_frame(text) else {
            return;
        };
        let Ok(channel) = crate::bundle::canonicalize_channel(&channel) else {
            eprintln!("warning: dropping frame with invalid channel `{channel}`");
            return;
        };
        match channel.as_str() {
            crate::bundle::channel::BUNDLES_CHANNEL => {
                if let Err(err) = bus.handle_bundles_ws_frame(&peer, &value).await {
                    eprintln!("warning: `{channel}` did not take a frame: {err}");
                }
            }
            crate::module_channel::MODULE_DISPATCH_CHANNEL => {
                bus.handle_modules_ws_frame(&peer, &value);
            }
            _ => {
                if let Err(err) = bus.dispatch_ingress(&channel, &peer, value).await {
                    eprintln!("warning: `{channel}` did not take a frame: {err}");
                }
            }
        }
    }

    fn authorize(
        auth: &Option<ClientCredential>,
        headers: &mut Vec<(String, String)>,
    ) -> Result<(), KernelError> {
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
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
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
    ) -> Result<tokio::sync::oneshot::Receiver<()>, KernelError> {
        let url = Self::ws_url(url);
        let url = url.as_str();
        let mut headers = vec![
            (CONNECT_UID_HEADER.to_string(), self.uid.clone()),
            (
                MACHINE_HEADER.to_string(),
                MachineIdentity::local().header(),
            ),
        ];
        Self::authorize(&self.auth, &mut headers)?;
        // A released claim means the daemon that held this port is gone; its
        // socket may still linger, so raise the successor before dialing it.
        // Only for the daemon this home itself held: a home that never held
        // one is a guest of somebody else's daemon, and booting a daemon of
        // its own here would delay the dial — and its refusal — by seconds.
        if crate::host::is_loopback(url)
            && let Some(paths) = &self.paths
            && KernelRuntime::running_daemon_url(paths).is_none()
            && KernelRuntime::last_daemon_port(paths)
                .is_some_and(|port| url.ends_with(&format!(":{port}")))
        {
            let _ = KernelRuntime::ensure_embedded_in(paths).await;
        }
        let dial = self.socket.connect_ws(url, &headers).await;
        let dial = match dial {
            Ok(value) => Ok(value),
            Err((status, msg)) => {
                if status.is_none()
                    && crate::host::is_loopback(url)
                    && let Some(paths) = &self.paths
                {
                    let _ = KernelRuntime::ensure_embedded_in(paths).await;
                    self.socket.connect_ws(url, &headers).await
                } else {
                    Err((status, msg))
                }
            }
        };
        let (mut inbound, egress, remote) = dial.map_err(|(status, msg)| match status {
            Some(code) => KernelError::Http {
                status: code,
                message: msg.to_string(),
            },
            None => KernelError::internal(msg),
        })?;
        // The link is keyed by the uid the daemon answered with, the way the
        // daemon keys this client's link, so a frame addressed to the daemon
        // by name finds it. A daemon that named itself nowhere is still a
        // link, under the one name this side has for it.
        let remote = remote.unwrap_or_else(|| "remote".to_string());
        // The link's own cancel rides the registration: an eviction — this
        // client's own writes filling the socket it never drains — ends the
        // reader too, so the redialer opens a fresh link instead of waiting
        // on one this hub no longer admits through.
        let (kick_tx, kick_rx) = tokio::sync::oneshot::channel::<()>();
        let conn_id = self.register(&remote, None, egress, Some(kick_tx));
        let (drop_tx, drop_rx) = tokio::sync::oneshot::channel();
        // Held so `reconnect` can end a link that suspended itself.
        let (cut_tx, cut_rx) = tokio::sync::oneshot::channel::<()>();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_cancel = Some(cut_tx);
        let hub = self.clone();
        let bus = bus.clone();
        // Registration, the cancellation handles, and the reader are wired
        // with no await between them: a link never sits in the table with
        // nobody coming to read it. A reconnect that lands after this point
        // ends the link through its cut; one that lands before it ends the
        // dial, and nothing was registered to orphan.
        tokio::spawn(async move {
            // The link just opened, and the guest has been waiting for
            // exactly this: subscriptions it dropped when the last one died
            // re-open now, not at the end of a backoff. The daemon hears
            // nothing of it — the frame rides the client's own bus.
            let _ = bus
                .publish(
                    crate::wasm::LINK_UP_CHANNEL,
                    Some(&hub.uid),
                    Vec::new(),
                    Some(&hub.uid),
                )
                .await;
            let mut cut = std::pin::pin!(cut_rx);
            let mut kick = std::pin::pin!(kick_rx);
            // The read loop only enqueues: a frame's own run — a subscribe, an
            // update — may take as long as wasm takes, and none of it may hold
            // the socket, or the silence a busy link makes would mourn it
            // while it still speaks. One queue per link, one consumer: frames
            // keep their arrival order.
            let (queue_tx, queue_rx) = mpsc::unbounded_channel();
            let forwarder = tokio::spawn(forward_frames(bus.clone(), queue_rx));
            loop {
                tokio::select! {
                    frame = inbound.next() => match frame {
                        Some(Ok(text)) => {
                            let _ = queue_tx.send(text);
                        }
                        _ => break,
                    },
                    _ = &mut cut => break,
                    _ = &mut kick => break,
                }
            }
            forwarder.abort();
            hub.unregister(&remote, conn_id);
            // A link that ends takes the readers it carried: each one is a
            // subscription on that link and has to open again on the next,
            // naming the version it holds. This is not only for a daemon that
            // is gone — a link that suspended itself ends the same way, and
            // the guest's LINK_GONE handling keeps the session-wide `rpc`
            // reader.
            let _ = bus
                .publish(
                    crate::wasm::LINK_GONE_CHANNEL,
                    Some(&hub.uid),
                    Vec::new(),
                    Some(&hub.uid),
                )
                .await;
            let _ = drop_tx.send(());
        });
        Ok(drop_rx)
    }

    /// Redials the daemon, reopening what the old link carried. A suspended
    /// process returns to a link that never failed, so only the caller that
    /// knows it is running again can say so. Works whatever the link is doing:
    /// live, dialing, or the redialer sleeping off a failure.
    pub fn reconnect(&self) {
        let (cut, wake) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // The ask carries news the dialer does not have: whatever it was
            // backing off from, the caller says the way is open now. A
            // refusal the gate itself gave — another key's token — is not
            // mended by redialing, and stays until a credential answers.
            if !state
                .last_error
                .as_ref()
                .is_some_and(|err| matches!(err.status(), Some(401 | 403)))
            {
                state.last_error = None;
            }
            (state.active_cancel.take(), state.wake_reconnect.clone())
        };
        if let Some(cut) = cut {
            let _ = cut.send(());
        }
        if let Some(wake) = wake {
            wake.notify_one();
        }
    }

    /// Keep a client-side link to the remote daemon alive, redialing on drop.
    /// The task registers itself so `shutdown` — a dropped client — can stop
    /// it instead of letting it dial for nobody.
    pub fn spawn_remote(&self, bus: crate::wasm::Bus, url: String) {
        /// Where a failed dial's next try starts, and the ceiling it grows to.
        const INITIAL_BACKOFF: Duration = Duration::from_millis(250);
        const MAX_BACKOFF: Duration = Duration::from_secs(5);
        let hub = self.clone();
        let task = tokio::spawn(async move {
            let closed = || hub.state.lock().unwrap_or_else(|e| e.into_inner()).closed;
            if closed() {
                return;
            }
            let wake = hub
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .wake_reconnect
                .clone();
            let Some(wake) = wake else {
                return;
            };
            let mut backoff = INITIAL_BACKOFF;
            loop {
                // The dial itself is interruptible: a reconnect asks for a
                // link now, and a handshake stuck on a black hole must not
                // stand in its way.
                let (dial_cancel_tx, dial_cancel_rx) = tokio::sync::oneshot::channel::<()>();
                hub.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active_cancel = Some(dial_cancel_tx);
                let mut dial_cancel_rx = std::pin::pin!(dial_cancel_rx);
                let dialed = tokio::select! {
                    dialed = hub.connect(&bus, &url) => dialed,
                    _ = &mut dial_cancel_rx => continue,
                };
                match dialed {
                    Ok(drop_rx) => {
                        backoff = INITIAL_BACKOFF;
                        hub.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .last_error = None;
                        let _ = drop_rx.await;
                    }
                    Err(err) => {
                        // A refusal the daemon's gate gave — another key's
                        // token, an expired one — will be given again on
                        // every redial: keep it, and stop asking until
                        // something says the door may open again. The task
                        // does not die here: the same loop is standing by
                        // when a reconnect or a fresh credential knocks.
                        let refused = matches!(err.status(), Some(401 | 403));
                        let frame = crate::transport::link_error_frame(&err);
                        hub.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .last_error = Some(err);
                        let _ = bus
                            .publish(
                                crate::wasm::LINK_ERROR_CHANNEL,
                                Some(&hub.uid),
                                frame.into_bytes(),
                                Some(&hub.uid),
                            )
                            .await;
                        if refused {
                            wake.notified().await;
                            backoff = INITIAL_BACKOFF;
                            continue;
                        }
                    }
                }
                // The wait between tries hears the same knock: a reconnect
                // redials now, not at the end of a backoff that has barely
                // begun. A wake also forgets how long the failures had run.
                tokio::select! {
                    // Only a wait that ran out doubles: a wake already says
                    // where the next wait starts.
                    _ = tokio::time::sleep(backoff) => {
                        backoff = (backoff * 2).min(MAX_BACKOFF);
                    }
                    _ = wake.notified() => backoff = INITIAL_BACKOFF,
                }
                if closed() {
                    return;
                }
            }
        });
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = state.remote_task.replace(task.abort_handle()) {
            old.abort();
        }
    }
}

/// The WebSocket upgrade a bus request carries, served here so a link's
/// admission and its cleanup live in one file.
///
/// Authorization has already passed; a request that does not upgrade answers
/// `None` and falls through to the gateway's own routes. The link is
/// registered as the first thing the upgraded socket does — an upgrade that
/// never completes registers nothing — and the cleanup runs where the socket's
/// loop ends, so no exit leaves a dead entry in the table.
pub(crate) async fn accept(
    orchestrator: Orchestrator,
    mut stopped: tokio::sync::watch::Receiver<()>,
    headers: &[(String, String)],
    parts: &mut axum::http::request::Parts,
) -> Option<Response> {
    let upgrade = WebSocketUpgrade::from_request_parts(parts, &orchestrator)
        .await
        .ok()?;
    let Some(hub) = orchestrator.connections() else {
        return Some((StatusCode::SERVICE_UNAVAILABLE, "connections not ready").into_response());
    };
    let Some(uid) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(CONNECT_UID_HEADER))
        .map(|(_, value)| value.clone())
    else {
        return Some((StatusCode::BAD_REQUEST, "missing x-ride-connect-uid").into_response());
    };
    let identity = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(MACHINE_HEADER))
        .and_then(|(_, value)| MachineIdentity::parse(value));
    let (egress_tx, egress_rx) = mpsc::channel::<String>(256);
    let inbound_bus = orchestrator.bus();
    let own_uid = hub.uid.clone();
    let mut response = upgrade
        .max_message_size(MAX_SOCKET_FRAME_BYTES)
        .max_frame_size(MAX_SOCKET_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
            let conn_id = hub.register(&uid, identity.clone(), egress_tx, Some(cancel_tx));
            // A machine's arrival is announced off this task: the link's
            // own loop must start reading at once, and what hears the
            // announcement may take as long as a wasm call takes.
            if let Some(identity) = identity {
                let bus = inbound_bus.clone();
                let joined = uid.clone();
                tokio::spawn(async move {
                    let frame = serde_json::to_string(&identity).unwrap_or_default();
                    let _ = bus
                        .publish(
                            crate::wasm::MACHINE_JOIN_CHANNEL,
                            Some(&joined),
                            frame.into_bytes(),
                            Some(&joined),
                        )
                        .await;
                });
            }
            let mut cancel_rx = std::pin::pin!(cancel_rx);
            let (out, mut input) = socket.split();
            let (flush_tx, flush_rx) = mpsc::unbounded_channel();
            // The write half lives in its own task, fed by the guest's
            // egress, and dies when the read loop does: an aborted task
            // drops the sink with it. Its own death — a socket that
            // stopped taking frames — is what tells the read loop to stop
            // reading a link that can no longer be written.
            let (write_failed_tx, write_failed_rx) = tokio::sync::oneshot::channel();
            let writer = tokio::spawn(write_half(
                out,
                egress_rx,
                flush_rx,
                std::future::pending::<()>(),
                Some(write_failed_tx),
            ));
            let mut write_failed_rx = std::pin::pin!(write_failed_rx);
            let mut deadline = Box::pin(tokio::time::sleep(QUIET_AFTER));
            // Frames queue in arrival order; one consumer drains them, so
            // the read loop never waits on a frame's own run — pings and
            // pongs keep flowing while wasm serves a subscribe.
            let (queue_tx, queue_rx) = mpsc::unbounded_channel();
            let forwarder = tokio::spawn(forward_frames(inbound_bus.clone(), queue_rx));
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    // A newer registration took this peer over: stop now.
                    _ = &mut cancel_rx => break,
                    // The write half gave up — frames are piling onto a
                    // socket that stopped taking them.
                    _ = &mut write_failed_rx => break,
                    // Silence itself is the goodbye: a peer that neither
                    // speaks nor answers a ping for QUIET_AFTER is gone.
                    _ = &mut deadline => break,
                    incoming = input.next() => {
                        let Some(Ok(msg)) = incoming else { break };
                        match msg {
                            Message::Text(text) => {
                                let _ = queue_tx.send(text.to_string());
                            }
                            Message::Close(_) => break,
                            // A read ping queues its pong in the wire's
                            // own buffer; the flush makes it leave now
                            // instead of riding the next frame written.
                            Message::Ping(_) => {
                                let _ = flush_tx.send(());
                            }
                            _ => {}
                        }
                        deadline.as_mut().reset(tokio::time::Instant::now() + QUIET_AFTER);
                    }
                }
            }
            // The reader ends first, the write half with it, before any
            // goodbye is announced.
            writer.abort();
            forwarder.abort();
            // Only the generation still registered says goodbye: one a
            // newer socket replaced has peers of its own no more, and its
            // goodbye would land on the newcomer's subscriptions.
            if let Some(gone) = hub.unregister(&uid, conn_id) {
                let _ = inbound_bus
                    .publish(
                        crate::wasm::LINK_GONE_CHANNEL,
                        Some(&uid),
                        Vec::new(),
                        Some(&uid),
                    )
                    .await;
                if gone.identity.is_some() {
                    let _ = inbound_bus
                        .publish(
                            crate::wasm::MACHINE_LEAVE_CHANNEL,
                            Some(&uid),
                            Vec::new(),
                            Some(&uid),
                        )
                        .await;
                }
            }
        });
    if let Ok(value) = axum::http::HeaderValue::from_str(&own_uid) {
        response.headers_mut().insert(CONNECT_UID_HEADER, value);
    }
    Some(response)
}

/// The frames a write half speaks, spelled once for the two sockets this
/// process holds — axum's on the daemon's side, tungstenite's on the client's.
pub(crate) trait WireFrame {
    fn ping() -> Self;
    fn text(text: String) -> Self;
}

impl WireFrame for Message {
    fn ping() -> Self {
        Message::Ping(Vec::new().into())
    }
    fn text(text: String) -> Self {
        Message::Text(text.into())
    }
}

impl WireFrame for tokio_tungstenite::tungstenite::Message {
    fn ping() -> Self {
        tokio_tungstenite::tungstenite::Message::Ping(Vec::new().into())
    }
    fn text(text: String) -> Self {
        tokio_tungstenite::tungstenite::Message::Text(text.into())
    }
}

/// One send, with [`WRITE_TIMEOUT`] to take it. `false` says the socket did
/// not take the frame in time — treat it as gone, whatever the TCP level
/// claims: a peer that stopped reading holds every frame after its buffer
/// fills, and no amount of waiting turns that into progress.
async fn timed_send<W, F>(out: &mut W, frame: F) -> bool
where
    W: futures::Sink<F> + Unpin,
    F: WireFrame,
{
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, out.send(frame)).await,
        Ok(Ok(()))
    )
}

/// One write half, shared by both sockets this process speaks on: drain
/// `outgoing` as text frames, beat a ping every [`PING_EVERY`], and flush at
/// once whenever the read half asks. Every send gets [`WRITE_TIMEOUT`].
///
/// When the half stops — a send that failed or timed out, or a channel the
/// hub dropped — `broke` is fired, so the reader ends with it instead of
/// sitting out its whole quiet window on a socket nobody can write to
/// any more. `stop` is the reader's own goodbye; when it fires first, the
/// `broke` side is already dropped and the send lands nowhere.
///
/// A channel gone quiet is an exit, not an idle wait: `outgoing.recv()`
/// answering `None` ends the loop, for a closed channel would answer `None`
/// forever and spin.
pub(crate) async fn write_half<W, F>(
    out: W,
    mut outgoing: mpsc::Receiver<String>,
    mut flush: mpsc::UnboundedReceiver<()>,
    stop: impl Future<Output = ()> + Send,
    broke: Option<tokio::sync::oneshot::Sender<()>>,
) where
    W: futures::Sink<F> + Unpin + Send,
    F: WireFrame,
{
    let mut out = out;
    // The first beat waits a whole period: a link beats to prove it is alive
    // after a while, not to announce itself the moment it opens.
    let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut stop = std::pin::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = beat.tick() => {
                if !timed_send(&mut out, F::ping()).await {
                    break;
                }
            }
            frame = outgoing.recv() => {
                let Some(text) = frame else { break };
                if !timed_send(&mut out, F::text(text)).await {
                    break;
                }
            }
            Some(()) = flush.recv() => {
                let flushed =
                    tokio::time::timeout(WRITE_TIMEOUT, out.flush()).await;
                if !matches!(flushed, Ok(Ok(()))) {
                    break;
                }
            }
        }
    }
    let _ = out.close().await;
    if let Some(broke) = broke {
        let _ = broke.send(());
    }
}

/// Drain a socket's frame queue in arrival order, handing each frame to the
/// bus channel it names. The read loop only enqueues; this runs on its own,
/// so a frame whose wasm run takes a while queues the ones behind it instead
/// of holding the socket.
pub(crate) async fn forward_frames(
    bus: crate::wasm::Bus,
    mut queue: mpsc::UnboundedReceiver<String>,
) {
    while let Some(text) = queue.recv().await {
        ConnectionHub::take(&bus, &text).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second registration for a peer is that peer's newest generation: the
    /// old link is cancelled on the spot, and only the newcomer's unregister
    /// takes the entry — the old socket's cleanup must not end the link that
    /// replaced it.
    #[test]
    fn re_registering_same_uid_cancels_old_and_old_unregister_keeps_new() {
        let hub = ConnectionHub::new(None, None);
        let (old_cancel, mut old_cancel_rx) = tokio::sync::oneshot::channel();
        let (old_egress, _old_frames) = mpsc::channel(8);
        let old_id = hub.register("machine@abc", None, old_egress, Some(old_cancel));
        let (new_egress, _new_frames) = mpsc::channel(8);
        let new_id = hub.register("machine@abc", None, new_egress, None);
        assert_ne!(old_id, new_id, "a registration is a new generation");
        assert!(
            old_cancel_rx.try_recv().is_ok(),
            "the link it replaced is cancelled at once"
        );
        assert!(
            hub.deliver(Some("machine@abc"), "ch", "hi".into()).is_ok(),
            "the newcomer is the link frames go to"
        );
        assert!(
            hub.unregister("machine@abc", old_id).is_none(),
            "the old socket's cleanup must not end its replacement"
        );
        assert!(
            hub.unregister("machine@abc", new_id).is_some(),
            "the newest generation takes itself off"
        );
    }

    /// The identity a dialer declares survives the header: form-encoded,
    /// so a cwd that is not ASCII still arrives whole, and every field comes
    /// back under the name it left with. A header missing one is no identity.
    #[test]
    fn a_machine_identity_survives_its_header() {
        let identity = MachineIdentity {
            machine_code: "mq7f3a".into(),
            cwd: "D:\\用户\\工作区".into(),
            os: "windows".into(),
            arch: "aarch64".into(),
        };
        assert_eq!(MachineIdentity::parse(&identity.header()), Some(identity));
        let partial = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("machine", "mq7f3a")
            .append_pair("cwd", "/tmp")
            .finish();
        assert_eq!(MachineIdentity::parse(&partial), None);
        assert_eq!(MachineIdentity::parse(""), None);
    }

    /// A link whose socket nobody drains is evicted by the write it refuses:
    /// it leaves the table and its cancel fires, so the peer redials instead
    /// of staying registered while every frame after the first dies in a full
    /// buffer.
    #[tokio::test]
    async fn full_egress_evicts_slow_connection() {
        let hub = ConnectionHub::new(None, None);
        let (cancel, mut cancel_rx) = tokio::sync::oneshot::channel();
        let (egress, _frames) = mpsc::channel(1);
        let conn_id = hub.register("machine@slow", None, egress, Some(cancel));
        hub.deliver(Some("machine@slow"), "ch", "one".into())
            .expect("the first frame takes the one empty slot");
        assert!(
            hub.deliver(Some("machine@slow"), "ch", "two".into())
                .is_err(),
            "a frame a full link refuses is an error, not a quiet drop"
        );
        assert!(
            cancel_rx.try_recv().is_ok(),
            "the slow link is cancelled with its eviction"
        );
        assert!(
            hub.unregister("machine@slow", conn_id).is_none(),
            "the eviction already took the entry"
        );
    }

    #[test]
    fn custom_connect_id_and_connected_machines_snapshot_work() {
        let hub = ConnectionHub::new_with_connect_id(None, None, Some("gui12345".into()));
        assert_eq!(hub.connect_id(), "gui12345");
        let (egress, _rx) = mpsc::channel(4);
        let ident = MachineIdentity {
            machine_code: "m1".into(),
            cwd: "/work".into(),
            os: "android".into(),
            arch: "aarch64".into(),
        };
        hub.register("m1@gui12345", Some(ident.clone()), egress, None);
        let list = hub.connected_machines();
        assert_eq!(list, vec![("m1@gui12345".to_string(), ident)]);
    }
}
