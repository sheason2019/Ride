//! Complete Wasm daemon server (`StdComponent`) executing inside `ride-kernel`.
//!
//! Hosts the workspace (`Ride`), `Machines`, and `OwnClient`
//! behind the strongly-typed `workspace` and `WASI HTTP handler` WIT exports,
//! with stream traffic arriving as `ride-network` chains on each channel a peer
//! subscribes to.

//! Serving gateway: `ride:std/workspace` with the kernel HTTP/WebSocket gateways.

pub mod agents;
pub mod bundles;
pub mod media;
pub mod prompts;
pub mod response;
pub mod tools;

pub use crate::platform::config::{DaemonConfig, WorkspaceOpenInit};

use crate::BusError;
use crate::machine::dispatch::{self, Attachment, Machines, serve_own_client};
use crate::ride::std::context::WorkspaceOpenContext;
use crate::server::response::{ServeError, ServerResponse};
use crate::workspace::Ride;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

struct HostedDaemonState {
    workspace: Arc<Ride>,
    machines: Machines,
    own_client: Option<Attachment>,
}

impl Drop for HostedDaemonState {
    fn drop(&mut self) {
        drop(self.own_client.take());
    }
}

static STATE: LazyLock<RwLock<Option<Arc<HostedDaemonState>>>> =
    LazyLock::new(|| RwLock::new(None));

/// A lifecycle `init` is rebuilding this instance's workspace: it is a
/// replacement under probe, and the instance it replaces may still be
/// answering. Opens made during the rebuild keep the busy states the
/// documents hold — those runs belong to the old instance until it retires.
/// A daemon that truly died has no rebuild in progress, so its next open
/// reads an abandoned run as interrupted, exactly as before.
static REOPENING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a lifecycle `init` is rebuilding this instance's workspace.
pub(crate) fn is_reopening() -> bool {
    REOPENING.load(std::sync::atomic::Ordering::Acquire)
}

fn daemon_state() -> Result<Arc<HostedDaemonState>, BusError> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| BusError::new("unavailable", "workspace not opened").with_status(503))
}

pub async fn open_workspace(ctx: &WorkspaceOpenContext) -> Result<(), BusError> {
    let config =
        serde_json::from_str(&ctx.config_json).map_err(|err| BusError::invalid(err.to_string()))?;
    open_workspace_inner(WorkspaceOpenInit {
        config,
        bundle_host_dir: std::path::PathBuf::from(&ctx.bundle_host_dir),
        machine_code: ctx.machine_code.clone(),
        host_os: ctx.host_os.clone(),
        host_arch: ctx.host_arch.clone(),
    })
    .await
}

struct HttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn handle_http(req: HttpRequest) -> Result<HttpResponse, BusError> {
    if req.method == "POST"
        && let Some(task_id) = req.path.strip_prefix("/api/exec/")
    {
        let state = daemon_state()?;
        let mut start = 0usize;
        for (at, byte) in req.body.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            let line = &req.body[start..=at];
            start = at + 1;
            match dispatch::server::exec_line(&state.machines, task_id, line) {
                Ok((true, body)) => {
                    return Ok(HttpResponse {
                        status: 200,
                        headers: vec![("content-type".into(), "application/json".into())],
                        body,
                    });
                }
                Ok((false, _)) => {}
                Err(err) => return exec_error(err),
            }
        }
        match dispatch::server::exec_eof(&state.machines, task_id, &req.body[start..]) {
            Ok(body) => {
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body,
                });
            }
            Err(err) => return exec_error(err),
        }
    }
    let resp = dispatch_http(&req).await;
    Ok(HttpResponse {
        status: resp.status,
        headers: resp.headers,
        body: resp.body,
    })
}

fn exec_error(err: String) -> Result<HttpResponse, BusError> {
    let status = err
        .strip_prefix("404:")
        .map(|body| HttpResponse {
            status: 404,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
        })
        .unwrap_or(HttpResponse {
            status: 500,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: err.into_bytes(),
        });
    Ok(status)
}

pub async fn serve_ws(
    channel: &str,
    source: &str,
    value: &str,
    in_rx: UnboundedReceiver<String>,
) -> Result<BoxStream<'static, String>, BusError> {
    let state = daemon_state()?;

    let text_stream = match channel {
        "models" => agents::ws_models(state.workspace.clone()),
        "agents" => agents::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "dispatch" => {
            let connect_id = source.rsplit('@').next().unwrap_or(source);
            dispatch::server::ws_dispatch(&state.machines, connect_id, value)?
        }
        "agent-events" => {
            let parsed: serde_json::Value = serde_json::from_str(value)
                .map_err(|err| BusError::new("bad_request", err.to_string()))?;
            let id = parsed
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| BusError::new("bad_request", "agent-events needs an id"))?;
            let query = parsed
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            prompts::ws_stream(state.workspace.clone(), id.to_string(), query, in_rx)
                .await
                .map_err(ServeError::into_ws_error)?
        }
        _ => return Err(BusError::not_found("not found")),
    };
    Ok(text_stream)
}

/// Rebuild the workspace this instance serves, as the lifecycle's `init`
/// asks: same open as the first, over the disk the last instance left.
pub(crate) async fn reopen_workspace(init: WorkspaceOpenInit) -> Result<(), BusError> {
    REOPENING.store(true, std::sync::atomic::Ordering::Release);
    let out = open_workspace_inner(init).await;
    REOPENING.store(false, std::sync::atomic::Ordering::Release);
    out
}

/// Let the served state go: wait out the turns this instance is still
/// answering, flush what every opened conversation still owes the disk, say
/// goodbye on each stream this daemon holds so its reader reopens on the
/// successor, then drop the state. Called from `teardown`, whose host-side
/// allowance is the drain's own; a turn that outruns it is cut by the abort,
/// as an interrupt would be.
pub(crate) async fn retire() {
    // A turn the old instance is still answering belongs to it: its words
    // reach the disk through this instance's own persisting, which only a
    // live store can do. The host's actor-level drain cannot see a turn —
    // the call that started one returns long before the turn does — so this
    // wait is what makes a swap hold still for it.
    let turns_within = std::time::Duration::from_secs(55);
    let deadline = std::time::Instant::now() + turns_within;
    loop {
        // The workspace is cloned out of the state before the await: a read
        // guard must not ride an await point, and the map is what says busy.
        let workspace = STATE
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|state| state.workspace.clone());
        let busy = match workspace {
            Some(workspace) => workspace
                .opened()
                .await
                .iter()
                .any(|agent| agent.status().is_busy()),
            None => false,
        };
        if !busy || std::time::Instant::now() >= deadline {
            break;
        }
        crate::platform::rt::sleep(std::time::Duration::from_millis(100)).await;
    }
    let state = STATE.write().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(state) = &state {
        for agent in state.workspace.opened().await {
            agent.history().persisted().await;
        }
    }
    let held: Vec<Arc<PeerStream>> = STREAMS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, stream)| stream)
        .collect();
    for stream in held {
        let (channel, peer) = &stream.key;
        let goodbye = error_frame(
            BusError::new(
                "stream_gone",
                "the daemon module was replaced; subscribe again",
            )
            .with_status(503),
        );
        if let Ok(text) = goodbye {
            crate::network::emit(channel, Some(peer), text).await;
        }
    }
    drop(state);
}

async fn open_workspace_inner(init: WorkspaceOpenInit) -> Result<(), BusError> {
    dispatch::set_host_identity(init.machine_code.clone(), init.host_os, init.host_arch);
    crate::platform::fs::set_bundle_host_dir(init.bundle_host_dir.clone());
    crate::platform::config::set_config_home(init.config.home.clone());
    let root = std::path::PathBuf::from(crate::platform::fs::BUNDLE_ROOT);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

    let machines = Machines::default();
    let workspace = Ride::open(&root, init.config.config, |ride| {
        tools::offered(ride, machines.clone())
    })
    .await
    .map_err(|e| e.to_string())?;

    let own_id = dispatch::connect_id();
    let own_client = serve_own_client(
        &machines,
        &own_id,
        &init.machine_code,
        &init.bundle_host_dir.display().to_string(),
    );

    prompts::serve_inboxes(workspace.clone());

    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(HostedDaemonState {
        workspace,
        machines,
        own_client: Some(own_client),
    }));
    Ok(())
}

async fn dispatch_http(req: &HttpRequest) -> ServerResponse {
    let body = req.body.clone();
    let state = match daemon_state() {
        Ok(s) => s,
        Err(msg) => return ServerResponse::text(503, msg.message),
    };

    let path = req.path.as_str();
    let method = req.method.as_str();
    let ws = &state.workspace;

    let result: Result<ServerResponse, ServeError> = match (method, path) {
        ("GET", "/api/config") => Ok(agents::handle_get_config(ws)),
        ("PUT", "/api/config") => agents::handle_put_config(ws, &body).await,
        ("PATCH", "/api/config") => agents::handle_patch_config(ws, &body).await,
        ("POST", "/api/config/reload") => agents::handle_reload(ws).await,
        ("POST", "/api/agents") => agents::handle_create(ws, &body).await,
        ("POST", "/api/bundles/import") => bundles::handle_import_bundle(ws, body).await,
        _ => {
            if let Some(rest) = path.strip_prefix("/api/agents/") {
                if let Some(id) = rest.strip_suffix("/self")
                    && method == "GET"
                {
                    agents::handle_self_state(ws, &percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/export")
                    && method == "GET"
                {
                    bundles::handle_export_agent(ws, &percent_decode(id)).await
                } else if !rest.contains('/') {
                    let id = percent_decode(rest);
                    match method {
                        "GET" => agents::handle_get_agent(ws, &id).await,
                        "DELETE" => agents::handle_delete_agent(ws, &id).await,
                        _ => return ServerResponse::text(405, "method not allowed"),
                    }
                } else {
                    return ServerResponse::text(404, "not found");
                }
            } else if let Some(rest) = path.strip_prefix("/api/media/")
                && let Some((ctx_enc, rel_enc)) = rest.split_once('/')
            {
                let ctx = percent_decode(ctx_enc);
                let rel = decode_media_path(rel_enc);
                match method {
                    "GET" => Ok(media::handle_get_media(ws, &ctx, &rel, &req.headers).await),
                    "POST" => media::handle_post_media(ws, &ctx, &rel, &body).await,
                    _ => return ServerResponse::text(405, "method not allowed"),
                }
            } else {
                return ServerResponse::text(404, "not found");
            }
        }
    };

    match result {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_media_path(path: &str) -> String {
    path.split('/')
        .map(percent_decode)
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether this instance is the daemon: the one role with a workspace to
/// serve. A client instance reads frames instead of serving them.
pub(crate) fn is_serving() -> bool {
    STATE.read().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// One frame off a socket, on `channel` from `peer`.
///
/// `rpc` answers each frame on its own; every other channel belongs to the
/// stream one peer holds for it, opened by the first frame and written to by
/// the ones after it. A peer holds one stream per channel — it reads `agents`
/// and `agent-events` at once — so the two together name a stream.
///
/// A stream whose peer is gone retires itself, since the frame it cannot write
/// is how it learns. Mostly nothing here watches for a dropped link: a client
/// keeps one uid across a redial, so the goodbye for its old socket can arrive
/// after its new one has subscribed, and acting on it would strand that peer.
/// The exception is `dispatch`, whose stream is the machine's socket itself —
/// a goodbye takes it, so the machine's next subscribe opens fresh instead of
/// being swallowed by the stale one.
pub(crate) async fn take_frame(channel: &str, peer: &str, text: String) {
    if channel == crate::network::LINK_GONE {
        // Taking the entry ends the stream: its task is cancelled, and the
        // attachment the task held drops, failing what it owed. The other
        // streams outlive their link — a client redials under the same uid,
        // and the goodbye for its old socket can arrive after its new one
        // has subscribed, so ending those would strand the peer.
        let old = STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&("dispatch".to_string(), peer.to_string()));
        if let Some(old) = old {
            old.abort.abort();
        }
        return;
    }
    if channel == crate::platform::wire::RPC_CHANNEL {
        let peer = peer.to_string();
        crate::platform::rt::spawn(async move { answer_rpc(peer, text).await });
        return;
    }
    // A frame carrying a `type` is a write for the stream already serving this
    // peer on this channel; it never opens a stream of its own.
    if serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .is_some_and(|frame| frame.get("type").is_some())
    {
        PeerStream::write(channel, peer, text);
    } else {
        PeerStream::open(channel, peer.to_string(), text);
    }
}

/// Request/response over the `rpc` channel: the frame goes through the same
/// handlers the HTTP gateway uses, and the answer goes back to the caller.
async fn answer_rpc(peer: String, text: String) {
    use crate::platform::wire::{RpcRequest, RpcResponse, decode_bytes, encode_bytes};
    let Ok(request) = serde_json::from_str::<RpcRequest>(&text) else {
        return;
    };
    let req = HttpRequest {
        method: request.method,
        path: request.path,
        headers: request.headers,
        body: decode_bytes(&request.body).unwrap_or_default(),
    };
    let resp = match handle_http(req).await {
        Ok(resp) => resp,
        Err(err) => HttpResponse {
            status: 500,
            headers: vec![],
            body: err.message.into_bytes(),
        },
    };
    let frame = RpcResponse {
        id: request.id,
        status: resp.status,
        headers: resp.headers,
        body: encode_bytes(&resp.body),
    };
    if let Ok(text) = serde_json::to_string(&frame) {
        crate::network::emit(crate::platform::wire::RPC_CHANNEL, Some(&peer), text).await;
    }
}

/// Which stream a peer holds: the channel it reads, and the peer reading it.
type StreamKey = (String, String);

/// Every peer's open stream, by channel and peer. The daemon's own map: it
/// lives as long as a workspace does.
static STREAMS: LazyLock<RwLock<HashMap<StreamKey, Arc<PeerStream>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// The stream one peer holds on one channel, written to whenever the peer
/// sends on that channel.
struct PeerStream {
    key: StreamKey,
    inbox: UnboundedSender<String>,
    /// The task serving this stream, by its cancel handle. Dropping the map
    /// entry drops what the map holds, but the serving task holds the stream
    /// itself — only the handle ends a stream whose entry is gone, and with
    /// it everything the stream was keeping: an attachment, a machine's link,
    /// the calls that hang on both.
    abort: futures::future::AbortHandle,
}

impl PeerStream {
    /// The stream `peer` holds on `channel`, when it is still alive.
    fn held(channel: &str, peer: &str) -> Option<Arc<PeerStream>> {
        STREAMS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(channel.to_string(), peer.to_string()))
            .cloned()
    }

    /// Hand a write to the stream this peer holds: the client's half of the
    /// conversation, applied by the daemon's stream.
    fn write(channel: &str, peer: &str, text: String) {
        if let Some(held) = Self::held(channel, peer) {
            let _ = held.inbox.send(text);
        }
    }

    /// Serve a subscription as this peer's stream.
    ///
    /// A listing keeps the stream the peer already has; a conversation or a
    /// `dispatch` always opens a fresh one, replacing what was held.
    ///
    /// A conversation stream is fed by the link its client reads, and that link
    /// can go without the daemon noticing: it only finds out when a frame it
    /// writes fails to arrive, and a quiet conversation writes none. So the
    /// stream kept here may be an orphan whose reader is gone. A client that
    /// redials names the conversation it holds from the connection id it always
    /// uses, and reusing the orphan swallows that subscribe — nothing is
    /// applied, and nothing opens in place of the stream that stopped. Its
    /// query names the version it holds, so the stream that opens answers with
    /// what it missed.
    ///
    /// `dispatch` is replaced the same way, and always: the stream is the
    /// machine's socket — its link registration and every call the machine
    /// owes live inside it — so serving a stale one strands the machine that
    /// just redialed, and keeping an orphan holds its calls open long after
    /// the socket stopped.
    ///
    /// A listing holds no inbound and goes on serving whichever link the peer
    /// has now; a second one would leave the first writing forever.
    fn open(channel: &str, peer: String, subscribe: String) {
        let agent = serde_json::from_str::<serde_json::Value>(&subscribe)
            .ok()
            .and_then(|value| value.get("id").and_then(|id| id.as_str()).map(String::from));
        let key = (channel.to_string(), peer);
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        match streams.get(&key) {
            // Nothing to do: a listing holds no inbound (only `agent-events`
            // is served one), so the stream it has goes on announcing every
            // change to whichever link the peer holds now. Writing the
            // subscribe into its inbox would hand a listing a frame nothing
            // reads, and would tell a future reader of that inbox that the
            // subscribe text was the conversation.
            Some(held) if agent.is_none() && channel != "dispatch" && !held.inbox.is_closed() => {
                return;
            }
            // The stream that stops serving ends with the entry: the task
            // holding it must hear the replacement, or it keeps what it
            // holds — a machine's link registration, its owed calls — long
            // after anything reads them.
            _ => {
                if let Some(old) = streams.remove(&key) {
                    old.abort.abort();
                }
            }
        }
        let (inbox, incoming) = unbounded_channel();
        let (abort, registration) = futures::future::AbortHandle::new_pair();
        let held = Arc::new(PeerStream {
            key: key.clone(),
            inbox,
            abort,
        });
        streams.insert(key, held.clone());
        drop(streams);
        // An aborted serve resolves as cancelled and drops: the stream it
        // held — an attachment, the calls hanging on it — ends with it.
        crate::platform::rt::spawn({
            let held = Arc::clone(&held);
            async move {
                let _ =
                    futures::future::Abortable::new(held.serve(subscribe, incoming), registration)
                        .await;
            }
        });
    }

    /// Serve `subscribe` to its end, writing each frame to this peer. A frame
    /// the wire refuses means the peer is gone: stop rather than write into
    /// nothing for the rest of the conversation.
    async fn serve(self: Arc<Self>, subscribe: String, incoming: UnboundedReceiver<String>) {
        let (channel, peer) = &self.key;
        let mut frames = match serve_ws(channel, peer, &subscribe, incoming).await {
            Ok(frames) => frames,
            // Nothing to serve an agent that is not there yet; a reader that
            // waited hears why rather than watching the stream go quiet.
            Err(err) => {
                if err.code != "unavailable"
                    && let Ok(text) = error_frame(err)
                {
                    crate::network::emit(channel, Some(peer), text).await;
                }
                Self::retire(&self);
                return;
            }
        };
        while let Some(text) = frames.next().await {
            if !crate::network::emit(channel, Some(peer), text).await {
                break;
            }
        }
        Self::retire(&self);
    }

    /// Drop this stream's entry, unless a newer stream for the same pair has
    /// already replaced it.
    fn retire(&self) {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if streams
            .get(&self.key)
            .is_some_and(|held| std::ptr::eq(Arc::as_ptr(held), self))
        {
            streams.remove(&self.key);
        }
    }

    /// A stream for a test to hold in the map: its task handle is a live pair
    /// nobody polls, and `is_aborted` still says what took the entry.
    #[cfg(test)]
    fn held_at(key: StreamKey, inbox: UnboundedSender<String>) -> Self {
        Self {
            key,
            inbox,
            abort: futures::future::AbortHandle::new_pair().0,
        }
    }
}

/// The refusal a stream that cannot open answers with, as a frame.
fn error_frame(err: BusError) -> Result<String, serde_json::Error> {
    let failure = crate::platform::wire::Failure {
        code: err.code,
        message: err.message,
        status: err.status,
        detail: err.detail,
    };
    serde_json::to_string(&crate::view::SyncFrame::Error { failure })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A dropped link leaves the daemon's streams alone. A client redials under
    /// the same uid, so the goodbye for its old socket can arrive after its new
    /// one has subscribed: acting on it would stop a stream that is still being
    /// read.
    #[test]
    fn a_dropped_link_does_not_end_the_stream_a_peer_holds() {
        let (inbox, mut incoming) = unbounded_channel();
        let key = ("agent-events".to_string(), "machine@abc".to_string());
        STREAMS.write().unwrap_or_else(|e| e.into_inner()).insert(
            key.clone(),
            Arc::new(PeerStream::held_at(key.clone(), inbox)),
        );
        futures::executor::block_on(take_frame(
            crate::network::LINK_GONE,
            "machine@abc",
            String::new(),
        ));
        assert!(
            PeerStream::held("agent-events", "machine@abc").is_some(),
            "the stream a peer holds outlives the goodbye for its old socket"
        );
        PeerStream::write("agent-events", "machine@abc", "a write".to_string());
        assert_eq!(
            incoming.try_recv().ok().as_deref(),
            Some("a write"),
            "a write still reaches the stream the peer holds"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    /// A conversation re-subscribed by the same peer opens a new stream, so the
    /// frames go into the inbox that peer reads now.
    ///
    /// The stream kept here may be an orphan: its reader is the client's link,
    /// and a link that dropped is only found when a frame fails to arrive, which
    /// a quiet conversation never gives it. A client redials under the same uid
    /// and names the conversation it holds again. Answering that into the orphan
    /// is what left a resumed phone waiting on frames nobody sent.
    #[test]
    fn a_resubscribed_conversation_replaces_the_stream_that_stopped_serving() {
        let peer = "machine@resub".to_string();
        let key = ("agent-events".to_string(), peer.clone());
        let (old, mut old_incoming) = unbounded_channel();
        let held = Arc::new(PeerStream::held_at(key.clone(), old));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), held.clone());

        // The same peer names the same conversation again.
        PeerStream::open(
            "agent-events",
            peer.clone(),
            json!({ "id": "alice" }).to_string(),
        );

        let replaced = PeerStream::held("agent-events", &peer).expect("a stream is still held");
        assert!(
            replaced.inbox.send("new frame".to_string()).is_ok(),
            "the peer has a stream to read"
        );
        assert_eq!(
            old_incoming.try_recv().ok().as_deref(),
            None,
            "the stream that stopped serving is not written to any more"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    /// A listing keeps the stream the peer already has: it holds no inbound, so
    /// it goes on serving whichever link the peer has now, and a second one
    /// would leave the first writing forever.
    #[test]
    fn a_resubscribed_listing_keeps_the_stream_it_has() {
        let peer = "machine@list".to_string();
        let key = ("agents".to_string(), peer.clone());
        let (held, mut incoming) = unbounded_channel();
        STREAMS.write().unwrap_or_else(|e| e.into_inner()).insert(
            key.clone(),
            Arc::new(PeerStream::held_at(key.clone(), held)),
        );

        PeerStream::open("agents", peer.clone(), String::new());

        PeerStream::write("agents", &peer, "a change".to_string());
        assert_eq!(
            incoming.try_recv().ok().as_deref(),
            Some("a change"),
            "the listing the peer held is the one written to"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    /// A machine's goodbye takes its dispatch stream — so its next subscribe
    /// opens fresh instead of being swallowed by the stale one — and takes
    /// nothing else: the other streams outlive their link, since the goodbye
    /// for a client's old socket can arrive after its new one subscribed.
    #[test]
    fn a_goodbye_takes_the_dispatch_stream_but_not_the_others() {
        let (dispatch, mut dispatch_incoming) = unbounded_channel();
        let (events, mut events_incoming) = unbounded_channel();
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        for (channel, inbox) in [("dispatch", dispatch), ("agent-events", events)] {
            let key = (channel.to_string(), "machine@goodbye".to_string());
            streams.insert(key.clone(), Arc::new(PeerStream::held_at(key, inbox)));
        }
        drop(streams);

        futures::executor::block_on(take_frame(
            crate::network::LINK_GONE,
            "machine@goodbye",
            String::new(),
        ));

        assert!(
            PeerStream::held("dispatch", "machine@goodbye").is_none(),
            "the dispatch stream a machine held ends with its socket"
        );
        PeerStream::write("agent-events", "machine@goodbye", "a change".to_string());
        assert_eq!(
            events_incoming.try_recv().ok().as_deref(),
            Some("a change"),
            "the stream a client holds outlives the goodbye for its old socket"
        );
        assert_eq!(dispatch_incoming.try_recv().ok(), None);
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&("agent-events".to_string(), "machine@goodbye".to_string()));
    }

    /// A machine re-subscribing dispatch replaces the stream that was held:
    /// the stale one holds the link registration and the calls of a socket
    /// that stopped, and serving it would strand the machine that redialed.
    #[test]
    fn a_resubscribed_dispatch_replaces_the_stream_that_was_held() {
        let peer = "machine@redispatch".to_string();
        let key = ("dispatch".to_string(), peer.clone());
        let (old, mut old_incoming) = unbounded_channel();
        let held = Arc::new(PeerStream::held_at(key.clone(), old));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), held.clone());

        PeerStream::open("dispatch", peer.clone(), String::new());

        let replaced = PeerStream::held("dispatch", &peer).expect("a stream is still held");
        assert!(
            !Arc::ptr_eq(&held, &replaced),
            "the subscribe opened a stream of its own instead of being swallowed"
        );
        assert!(
            held.abort.is_aborted(),
            "the stream that was held stops serving when it is replaced"
        );
        assert_eq!(
            old_incoming.try_recv().ok(),
            None,
            "the stream that was held is not written to any more"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    /// The goodbye ends the stream for good: the task serving it is aborted,
    /// so what the task held — an attachment, the machine's link, the calls
    /// owed on both — drops with it instead of hanging on a socket nobody
    /// reads. Dropping the map entry alone cannot do that: the task holds the
    /// stream itself.
    #[test]
    fn a_goodbye_aborts_the_dispatch_task_it_takes() {
        let (inbox, _incoming) = unbounded_channel();
        let key = ("dispatch".to_string(), "machine@abort".to_string());
        let held = Arc::new(PeerStream::held_at(key.clone(), inbox));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, held.clone());
        assert!(!held.abort.is_aborted());

        futures::executor::block_on(take_frame(
            crate::network::LINK_GONE,
            "machine@abort",
            String::new(),
        ));

        assert!(
            held.abort.is_aborted(),
            "the serving task hears the goodbye and ends"
        );
        assert!(
            PeerStream::held("dispatch", "machine@abort").is_none(),
            "the entry went with the stream"
        );
    }
}
