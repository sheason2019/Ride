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

use crate::doc::wire::Failure;

use crate::server::response::{ServeError, ServerResponse};
use crate::workspace::Ride;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

static STATE: LazyLock<RwLock<Option<Arc<Ride>>>> = LazyLock::new(|| RwLock::new(None));

/// The workspace the controlled extension APIs act on. Exposed to the host
/// module so a zero-permission bundle can read config and agent state without
/// ever opening a file or a document itself.
pub(crate) fn workspace() -> Result<Arc<Ride>, Failure> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| Failure::new("unavailable", "workspace not opened").with_status(503))
}

/// The provider table this instance owns, as the agent module asks for it on a
/// cold boot: the `providers` object out of `config.json`.
pub(crate) async fn answer_providers() -> Result<Vec<u8>, String> {
    let config = crate::config_fs::load_config()?;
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
    crate::config_fs::set_config_home(home);
    let config = crate::config_fs::load_config().map_err(|err| Failure::new("internal", err))?;
    let root = std::path::PathBuf::from("/bundle");
    std::fs::create_dir_all(&root).map_err(|e| Failure::new("internal", e.to_string()))?;

    let workspace =
        Ride::open(&root, config).map_err(|e| Failure::new("internal", e.to_string()))?;
    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(workspace);
    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn serve_ws(channel: &str) -> Result<BoxStream<'static, String>, Failure> {
    let ride = workspace()?;
    match channel {
        "models" => Ok(agents::ws_models(ride)),
        "agents" => agents::ws_changes(ride).await.map_err(|err| err.failure()),
        _ => Err(Failure::new("not_found", "not found").with_status(404)),
    }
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

async fn dispatch_http(req: &HttpRequest) -> ServerResponse {
    let body = req.body.clone();
    let ws = match workspace() {
        Ok(ws) => ws,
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

    let ws = &ws;

    let result: Result<ServerResponse, ServeError> = match (method, path) {
        ("GET", "/api/config") => Ok(agents::handle_get_config(ws)),
        ("PUT", "/api/config") => agents::handle_put_config(ws, &body).await,
        ("PATCH", "/api/config") => agents::handle_patch_config(ws, &body).await,
        ("POST", "/api/config/reload") => agents::handle_reload(ws).await,
        ("POST", "/api/agents") => agents::handle_create(ws, &body).await,
        ("POST", "/api/bundles/import") => crate::workspace::ride::bundle::import_bundle(ws, body)
            .await
            .map(|summary| ServerResponse::json(200, &summary))
            .map_err(Into::into),
        _ => {
            if let Some(rest) = path.strip_prefix("/api/agents/") {
                if let Some(id) = rest.strip_suffix("/self")
                    && method == "GET"
                {
                    agents::handle_self_state(&percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/export")
                    && method == "GET"
                {
                    crate::workspace::ride::bundle::export_agent(ws, &percent_decode(id))
                        .await
                        .map(|bytes| ServerResponse::bytes(200, "application/zip", bytes))
                        .map_err(Into::into)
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
    if channel == crate::doc::wire::RPC_CHANNEL {
        let peer = peer.to_string();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            answer_rpc(peer, text).await
        }));
        return;
    }
    PeerStream::open(channel, peer.to_string());
}

/// Request/response over the `rpc` channel: the frame goes through the same
/// handlers the HTTP gateway uses, and the answer goes back to the caller.
async fn answer_rpc(peer: String, text: String) {
    use crate::doc::wire::{RpcRequest, RpcResponse, decode_bytes, encode_bytes};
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
        crate::network::emit(crate::doc::wire::RPC_CHANNEL, Some(&peer), text).await;
    }
}

/// Which stream a peer holds: the channel it reads, and the peer reading it.
type StreamKey = (String, String);

/// Every peer's open stream, by channel and peer. The daemon's own map: it
/// lives as long as a workspace does.
static STREAMS: LazyLock<RwLock<HashMap<StreamKey, Arc<PeerStream>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// One server-push stream held by a peer on a channel (`models` or `agents`).
struct PeerStream {
    key: StreamKey,
    abort: futures::future::AbortHandle,
}

impl PeerStream {
    #[cfg(test)]
    fn held(channel: &str, peer: &str) -> Option<Arc<PeerStream>> {
        STREAMS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(channel.to_string(), peer.to_string()))
            .cloned()
    }

    fn replace(
        channel: &str,
        peer: String,
    ) -> (Arc<PeerStream>, futures::future::AbortRegistration) {
        let key = (channel.to_string(), peer);
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = streams.remove(&key) {
            old.abort.abort();
        }
        let (abort, registration) = futures::future::AbortHandle::new_pair();
        let held = Arc::new(PeerStream {
            key: key.clone(),
            abort,
        });
        streams.insert(key, held.clone());
        (held, registration)
    }

    /// Serve a subscription as this peer's stream — always a fresh one.
    fn open(channel: &str, peer: String) {
        let (held, registration) = Self::replace(channel, peer);
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = futures::future::Abortable::new(held.serve(), registration).await;
        }));
    }

    async fn serve(self: Arc<Self>) {
        let (channel, peer) = &self.key;
        let mut frames = match serve_ws(channel).await {
            Ok(frames) => frames,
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

    #[cfg(test)]
    fn held_at(key: StreamKey) -> Self {
        Self {
            key,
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

    #[test]
    fn a_dropped_link_ends_all_streams_a_peer_holds() {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        let mut held = Vec::new();
        for channel in ["models", "agents"] {
            let key = (channel.to_string(), "machine@goodbye".to_string());
            let stream = Arc::new(PeerStream::held_at(key.clone()));
            streams.insert(key, Arc::clone(&stream));
            held.push(stream);
        }
        let kept_key = ("models".to_string(), "machine@stays".to_string());
        let kept = Arc::new(PeerStream::held_at(kept_key.clone()));
        streams.insert(kept_key.clone(), Arc::clone(&kept));
        drop(streams);

        futures::executor::block_on(take_frame(
            crate::network::LINK_GONE,
            "machine@goodbye",
            String::new(),
        ));

        for channel in ["models", "agents"] {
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
            PeerStream::held("models", "machine@stays").is_some() && !kept.abort.is_aborted(),
            "a peer the goodbye does not name keeps its stream"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&kept_key);
    }

    #[test]
    fn a_resubscribed_listing_replaces_the_stream_it_has() {
        let peer = "machine@list".to_string();
        let key = ("agents".to_string(), peer.clone());
        let held = Arc::new(PeerStream::held_at(key.clone()));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), held.clone());

        let (_replacement, _reg) = PeerStream::replace("agents", peer.clone());

        let replaced = PeerStream::held("agents", &peer).expect("a stream is still held");
        assert!(
            !Arc::ptr_eq(&held, &replaced),
            "the subscribe opened a stream of its own instead of being swallowed"
        );
        assert!(
            held.abort.is_aborted(),
            "the stream the peer had stops serving when it is replaced"
        );
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }
}
