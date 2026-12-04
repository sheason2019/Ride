//! Complete Wasm daemon server (`StdComponent`) executing inside `ride-kernel`.
//!
//! Hosts the workspace (`Ride`), `Machines`, and `OwnClient`
//! behind the strongly-typed `workspace` and `WASI HTTP handler` WIT exports,
//! with stream traffic arriving as `ride-network` chains on each channel a peer
//! subscribes to.

//! Serving gateway: `ride:std/workspace` with the kernel HTTP/WebSocket gateways.

pub mod agents;
pub mod media;
pub mod response;

use crate::platform::wire::Failure;

pub use crate::doc::status::{AgentChange, AgentInfo, CreateAgent, ModelEntry};

use crate::server::response::{ServeError, ServerResponse};
pub mod bundles;
use crate::workspace::Ride;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

struct HostedDaemonState {
    workspace: Arc<Ride>,
}

static STATE: LazyLock<RwLock<Option<Arc<HostedDaemonState>>>> =
    LazyLock::new(|| RwLock::new(None));

fn daemon_state() -> Result<Arc<HostedDaemonState>, Failure> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| Failure::new("unavailable", "workspace not opened").with_status(503))
}

/// The workspace the controlled extension APIs act on. Exposed to the host
/// module so a zero-permission bundle can read config and agent state without
/// ever opening a file or a document itself.
pub(crate) fn workspace() -> Result<Arc<Ride>, Failure> {
    Ok(Arc::clone(&daemon_state()?.workspace))
}

/// The provider table this instance owns, as the agent module asks for it on a
/// cold boot: the `providers` object out of `config.json`.
pub(crate) async fn answer_providers() -> Result<Vec<u8>, String> {
    let config = crate::platform::config::load_config().await?;
    let providers = serde_json::to_value(&config.providers).map_err(|err| err.to_string())?;
    serde_json::to_vec(&crate::agent_api::ProvidersResponse {
        providers: Some(providers),
    })
    .map_err(|err| err.to_string())
}

/// One agent moved: the listing's screens re-read its row. What the news is to
/// them is one id, never a row.
pub(crate) async fn agent_changed(frame: &[u8]) {
    let Ok(changed) = serde_json::from_slice::<crate::agent_api::AgentChangedEvent>(frame) else {
        return;
    };
    if let Ok(workspace) = workspace() {
        let _ = workspace.changes.send(changed.agent_id);
    }
}

/// Opens the control plane this instance serves. The kernel injects
/// `RIDE_HOME` for a bundle granted `host_fs`. What this open does is read the
/// config file: a missing one is a first boot, and a broken one refuses this
/// instance's init, which is the swap's health probe. The agents themselves are
/// `ride-std-agent`'s to open, and it decides its own cold boot from the same
/// `connect_id`.
pub async fn open_workspace() -> Result<(), Failure> {
    let home = std::path::PathBuf::from(
        std::env::var("RIDE_HOME")
            .map_err(|err| Failure::new("internal", format!("RIDE_HOME: {err}")))?,
    );
    open_workspace_inner(home).await
}

struct HttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

pub async fn serve_ws(
    channel: &str,
    _source: &str,
    _value: &str,
    _in_rx: UnboundedReceiver<String>,
) -> Result<BoxStream<'static, String>, Failure> {
    let state = daemon_state()?;

    let text_stream = match channel {
        "models" => agents::ws_models(state.workspace.clone()),
        "agents" => agents::ws_changes(state.workspace.clone())
            .await
            .map_err(|err| err.failure())?,
        _ => return Err(Failure::new("not_found", "not found").with_status(404)),
    };
    Ok(text_stream)
}

/// Let the served state go: say goodbye on each stream this daemon holds so its
/// reader reopens on the successor, then drop the state.
///
/// The turns are not waited out here any more: they are `ride-std-agent`'s, and
/// that module's own `teardown` holds still for them. What is left for this
/// instance is its streams and the state behind them.
pub(crate) async fn retire() {
    let state = STATE.write().unwrap_or_else(|e| e.into_inner()).take();
    let held: Vec<Arc<PeerStream>> = STREAMS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, stream)| stream)
        .collect();
    for stream in held {
        let (channel, peer) = &stream.key;
        let goodbye = error_frame(
            Failure::new(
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

async fn open_workspace_inner(home: std::path::PathBuf) -> Result<(), Failure> {
    // The documents' persistence lives in the workspace and reads this
    // component's clock directly, so no sleeper hook needs setting here.
    crate::platform::config::set_config_home(home.clone());
    // Read the config the disk holds: a missing file is a first boot and is
    // created with a default; a broken one refuses this instance's init.
    let config = crate::platform::config::load_config()
        .await
        .map_err(|err| Failure::new("internal", err.to_string()))?;
    let root = std::path::PathBuf::from("/bundle");
    std::fs::create_dir_all(&root).map_err(|e| Failure::new("internal", e.to_string()))?;

    let workspace = Ride::open(&root, config)
        .await
        .map_err(|e| Failure::new("internal", e.to_string()))?;

    *STATE.write().unwrap_or_else(|e| e.into_inner()) =
        Some(Arc::new(HostedDaemonState { workspace }));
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

    // `/api/ext/<module>/<rest>` belongs to an optional bundle. The core does
    // not know which modules are mounted: it offers the request on the
    // extension channel and returns a 404 when nobody claims it.
    if let Some(rest) = path.strip_prefix("/api/ext/") {
        let (route, query_string) = rest.split_once('?').unwrap_or((rest, ""));
        let (module, path_part) = route.split_once('/').unwrap_or((route, ""));
        let query = query_string
            .split('&')
            .filter(|pair| !pair.is_empty())
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (percent_decode(key), percent_decode(value)))
            .collect();
        let response =
            crate::ext_host::ext_http(&crate::ride::std_workspace::ext::ExtHttpRequest {
                module: percent_decode(module),
                method: method.to_string(),
                path: format!("/{path_part}"),
                query,
                body: body.clone(),
            })
            .await;
        return response::ext_http(response);
    }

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
                    agents::handle_self_state(&percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/export")
                    && method == "GET"
                {
                    bundles::handle_export_agent(ws, &percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/messages")
                    && method == "POST"
                {
                    agents::handle_post_message(&percent_decode(id), &body).await
                } else if let Some(id) = rest.strip_suffix("/withdraw")
                    && method == "POST"
                {
                    agents::handle_withdraw(&percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/interrupt")
                    && method == "POST"
                {
                    agents::handle_interrupt(&percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/compact")
                    && method == "POST"
                {
                    agents::handle_compact(&percent_decode(id)).await
                } else if !rest.contains('/') {
                    let id = percent_decode(rest);
                    match method {
                        "GET" => agents::handle_get_agent(ws, &id).await,
                        "PATCH" => agents::handle_patch_agent(ws, &id, &body).await,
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
                    "GET" => Ok(media::handle_get_media(&ctx, &rel, &req.headers).await),
                    "POST" => media::handle_post_media(&ctx, &rel, &body).await,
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

/// One frame off a socket, on `channel` from `peer`.
///
/// `rpc` answers each frame on its own; every other channel belongs to the
/// stream one peer holds for it, opened by the first frame and written to by
/// the ones after it. A peer holds one stream per channel — it reads `agents`
/// and `models` at once — so the two together name a stream.
///
/// The goodbye a link sends takes every stream the peer holds. It can: the
/// hub only announces a goodbye when the peer's *newest* generation left —
/// a link a newer one replaced leaves silently — so the news cannot land
/// after the peer's next link has subscribed, and acting on it cannot strand
/// that peer. What the goodbye buys is a clean next link: every subscribe
/// the peer sends on it opens fresh, and the frames a fresh subscribe exists
/// to bring — a conversation's missed ops, a listing's full snapshot —
/// arrive again.
pub(crate) async fn take_frame(channel: &str, peer: &str, text: String) {
    if channel == crate::network::LINK_ERROR {
        // A refused dial already failed the request that caused it on the
        // session's own channel. Treating this as a stream frame would open a
        // `PeerStream` for a channel nobody serves, so record it and stop.
        eprintln!("warning: link {peer} refused a write: {text}");
        return;
    }
    if channel == crate::network::LINK_GONE {
        // Taking the entries ends the streams; the tasks serving them are
        // aborted outside the lock, since a task that wakes on its own abort
        // comes back here to retire itself. What the tasks held — an
        // attachment, the machine's link, the calls owed on both — drops
        // with them.
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        let taken: Vec<Arc<PeerStream>> = streams
            .keys()
            .filter(|key| key.1 == peer)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|key| streams.remove(&key))
            .collect();
        drop(streams);
        for old in taken {
            old.abort.abort();
        }
        return;
    }
    if channel == crate::platform::wire::RPC_CHANNEL {
        let peer = peer.to_string();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            answer_rpc(peer, text).await
        }));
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
    let resp = dispatch_http(&req).await;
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

    /// Serve a subscription as this peer's stream — always a fresh one.
    ///
    /// A stream kept here may be an orphan whose reader is gone: its reader is
    /// the client's link, and a link that dropped is only found when a frame
    /// it writes fails to arrive, which a quiet conversation — or a quiet
    /// listing — never gives it. A client that redials names what it holds
    /// from the connection id it always uses, and serving the orphan swallows
    /// that subscribe: nothing is applied, nothing opens in place of the
    /// stream that stopped, and the client sits on a break that ended long
    /// ago.
    ///
    /// So every subscribe replaces what was held, whatever the channel. That
    /// is also what re-serves a stream whose content is a whole: a listing's
    /// new stream answers with the full list again, a conversation's names
    /// the version it holds and gets what it missed — both on the link the
    /// peer reads now, which is what a stream kept from an earlier link
    /// cannot do.
    ///
    /// `dispatch` needed no convincing: the stream is the machine's socket —
    /// its link registration and every call the machine owes live inside it —
    /// so serving a stale one strands the machine that just redialed.
    fn open(channel: &str, peer: String, subscribe: String) {
        let key = (channel.to_string(), peer);
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        // The stream that stops serving ends with the entry: the task holding
        // it must hear the replacement, or it keeps what it holds — a
        // machine's link registration, its owed calls — long after anything
        // reads them.
        if let Some(old) = streams.remove(&key) {
            old.abort.abort();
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
        drop(wit_bindgen::rt::async_support::spawn_local({
            let held = Arc::clone(&held);
            async move {
                let _ =
                    futures::future::Abortable::new(held.serve(subscribe, incoming), registration)
                        .await;
            }
        }));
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

/// The refusal a stream that cannot open answers with, as a frame: the shape
/// both sync frames and the listing wire share, tagged `type`.
fn error_frame(failure: Failure) -> Result<String, serde_json::Error> {
    serde_json::to_string(&serde_json::json!({
        "type": "error",
        "failure": failure,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The goodbye for a peer takes every stream the peer holds — the
    /// machine's `dispatch`, and each channel a client keeps — and takes them
    /// for good: the task serving each is aborted, so what the tasks held (an
    /// attachment, the machine's link, the calls owed on both) drops with
    /// them. A peer on another link keeps what it holds: the goodbye names
    /// the peer that left, and only that one.
    ///
    /// Acting on the goodbye is safe now that the hub only says it when the
    /// peer's newest generation left — the news cannot land after the peer's
    /// next link has subscribed, so ending these streams cannot strand it.
    #[test]
    fn a_dropped_link_ends_all_streams_a_peer_holds() {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        let mut held = Vec::new();
        for channel in ["dispatch", "rpc", "agents"] {
            let key = (channel.to_string(), "machine@goodbye".to_string());
            let (inbox, _incoming) = unbounded_channel();
            let stream = Arc::new(PeerStream::held_at(key.clone(), inbox));
            streams.insert(key, Arc::clone(&stream));
            held.push(stream);
        }
        // A peer that did not leave holds its stream still.
        let (kept_inbox, mut kept_incoming) = unbounded_channel();
        let kept_key = ("rpc".to_string(), "machine@stays".to_string());
        let kept = Arc::new(PeerStream::held_at(kept_key.clone(), kept_inbox));
        streams.insert(kept_key.clone(), Arc::clone(&kept));
        drop(streams);

        futures::executor::block_on(take_frame(
            crate::network::LINK_GONE,
            "machine@goodbye",
            String::new(),
        ));

        for channel in ["dispatch", "rpc", "agents"] {
            assert!(
                PeerStream::held(channel, "machine@goodbye").is_none(),
                "the goodbye takes the {channel} stream the peer held"
            );
        }
        for stream in held {
            assert!(
                stream.abort.is_aborted(),
                "the serving task ends with the goodbye"
            );
        }
        assert!(
            PeerStream::held("rpc", "machine@stays").is_some() && !kept.abort.is_aborted(),
            "a peer the goodbye does not name keeps its stream"
        );
        PeerStream::write("rpc", "machine@stays", "a write".to_string());
        assert_eq!(
            kept_incoming.try_recv().ok().as_deref(),
            Some("a write"),
            "and what it holds is still written to"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&kept_key);
    }

    /// A listing re-subscribed by the same peer is served by a new stream:
    /// the one it held may be an orphan of a link that dropped — a listing
    /// is quiet, so nobody notices for a long time — and the subscribe is
    /// the newest word. The replacement also re-serves the whole: its stream
    /// answers with the full list again, on the link the peer holds now,
    /// which is what clears the client's view of the break.
    #[test]
    fn a_resubscribed_listing_replaces_the_stream_it_has() {
        let peer = "machine@list".to_string();
        let key = ("agents".to_string(), peer.clone());
        let (old, mut old_incoming) = unbounded_channel();
        let held = Arc::new(PeerStream::held_at(key.clone(), old));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), held.clone());

        PeerStream::open("agents", peer.clone(), String::new());

        let replaced = PeerStream::held("agents", &peer).expect("a stream is still held");
        assert!(
            !Arc::ptr_eq(&held, &replaced),
            "the subscribe opened a stream of its own instead of being swallowed"
        );
        assert!(
            held.abort.is_aborted(),
            "the stream the peer had stops serving when it is replaced"
        );
        assert!(
            replaced.inbox.send("a change".to_string()).is_ok(),
            "the replacement is the stream written to"
        );
        assert_eq!(
            old_incoming.try_recv().ok(),
            None,
            "the stream it had is not written to any more"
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
