//! Direct client RPC (`agent-rpc`) and throttled agent listing stream (`agents`).

use super::{AgentChange, AgentRpcRequest, AgentRpcResponse, ApiFailure, ApiResponse, wire_view};
use crate::agents::Agents;
use crate::store::StoreError;
use futures::StreamExt;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant};

pub(crate) const AGENT_RPC: &str = "agent-rpc";
pub(crate) const AGENTS_STREAM: &str = "agents";
pub(crate) const LINK_GONE: &str = "link-gone";
pub(crate) const LINK_ERROR: &str = "link-error";

/// How long one agent's changes wait before a second read of its row: the first
/// move reaches screens at once, and a burst behind it collapses into one read
/// per window.
const CHANGE_WINDOW: Duration = Duration::from_millis(200);

type StreamKey = (String, String);

static STREAMS: LazyLock<RwLock<HashMap<StreamKey, Arc<PeerStream>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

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

pub(crate) async fn handle_rpc(peer: String, text: String) {
    let response = match serde_json::from_str::<AgentRpcRequest>(&text) {
        Ok(req) => {
            let reply = super::server::answer(req.request).await;
            AgentRpcResponse {
                id: req.id,
                response: match reply {
                    Ok(ok) => ApiResponse::Ok(ok),
                    Err(err) => ApiResponse::Err(err),
                },
            }
        }
        Err(err) => {
            let id = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("id")?.as_str().map(str::to_string))
                .unwrap_or_default();
            AgentRpcResponse {
                id,
                response: ApiResponse::Err(ApiFailure::new(
                    "usage",
                    format!("the request did not read: {err}"),
                    400,
                )),
            }
        }
    };
    if let Ok(frame) = serde_json::to_string(&response) {
        crate::network::egress(AGENT_RPC, Some(&peer), frame).await;
    }
}

pub(crate) async fn subscribe_agents(peer: String) {
    let (held, registration) = PeerStream::replace(AGENTS_STREAM, peer);
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let _ = futures::future::Abortable::new(serve_agents(held), registration).await;
    }));
}

pub(crate) fn handle_link_gone(peer: &str) {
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
}

pub(crate) async fn retire_streams() {
    let held: Vec<Arc<PeerStream>> = STREAMS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, stream)| stream)
        .collect();
    if held.is_empty() {
        return;
    }
    let goodbye = serde_json::to_string(&serde_json::json!({
        "type": "error",
        "failure": ApiFailure::new(
            "stream_gone",
            "the daemon module was replaced; subscribe again",
            503,
        ),
    }));
    let Ok(goodbye) = goodbye else {
        return;
    };
    for stream in held {
        let (channel, peer) = &stream.key;
        stream.abort.abort();
        crate::network::egress(channel, Some(peer), goodbye.clone()).await;
    }
}

async fn serve_agents(stream: Arc<PeerStream>) {
    let (channel, peer) = &stream.key;
    let Some(agents) = crate::lifecycle::agents() else {
        stream.retire();
        return;
    };
    let rx = agents.changes().subscribe();
    crate::lifecycle::ensure_providers().await;
    let initial = match snapshot(&agents).await {
        Ok(change) => change,
        Err(err) => {
            if let Ok(text) = serde_json::to_string(&serde_json::json!({
                "type": "error",
                "failure": err,
            })) {
                crate::network::egress(channel, Some(peer), text).await;
            }
            stream.retire();
            return;
        }
    };
    if !emit_change(channel, peer, &initial).await {
        stream.retire();
        return;
    }
    let mut updates = std::pin::pin!(throttled(broadcast_stream(rx)));
    while let Some(id) = updates.next().await {
        if let Some(change) = read_change(&agents, id).await
            && !emit_change(channel, peer, &change).await
        {
            break;
        }
    }
    stream.retire();
}

async fn emit_change(channel: &str, peer: &str, change: &AgentChange) -> bool {
    let Ok(text) = serde_json::to_string(change) else {
        return true;
    };
    crate::network::egress(channel, Some(peer), text).await
}

async fn snapshot(agents: &Agents) -> Result<AgentChange, ApiFailure> {
    let views = agents
        .views()
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let providers = agents.settings().providers();
    let visible = views
        .into_iter()
        .filter(|view| view.meta.parent_id.is_none() || view.is_open)
        .map(|view| wire_view(view, &providers))
        .collect();
    Ok(AgentChange::Snapshot(visible))
}

async fn read_change(agents: &Agents, id: String) -> Option<AgentChange> {
    match agents.view(&id, false).await {
        Ok(view) => {
            if view.meta.parent_id.is_some() && !view.is_open {
                return None;
            }
            let providers = agents.settings().providers();
            Some(AgentChange::Changed(wire_view(view, &providers)))
        }
        Err(StoreError::UnknownAgent { .. }) => Some(AgentChange::Removed(id)),
        Err(err) => {
            eprintln!("warning: read agent {id}: {err}");
            None
        }
    }
}

fn broadcast_stream(
    mut rx: tokio::sync::broadcast::Receiver<String>,
) -> impl futures::Stream<Item = String> + Send + 'static {
    async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(item) => yield item,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}

fn throttled(
    changed: impl futures::Stream<Item = String> + Send + 'static,
) -> impl futures::Stream<Item = String> + Send + 'static {
    async_stream::stream! {
        use std::collections::HashSet;
        let mut changed = std::pin::pin!(changed);
        let mut last_sent: HashMap<String, Instant> = HashMap::new();
        let mut pending: HashSet<String> = HashSet::new();
        loop {
            let due = pending.iter().map(|id| last_sent[id] + CHANGE_WINDOW).min();
            tokio::select! {
                id = changed.next() => {
                    let Some(id) = id else {
                        for id in std::mem::take(&mut pending) {
                            yield id;
                        }
                        break;
                    };
                    let now = Instant::now();
                    let cooled = last_sent
                        .get(&id)
                        .is_none_or(|at| now.duration_since(*at) >= CHANGE_WINDOW);
                    if cooled {
                        pending.remove(&id);
                        last_sent.insert(id.clone(), now);
                        yield id;
                    } else {
                        pending.insert(id);
                    }
                }
                _ = crate::network::sleep(
                    due.unwrap_or_else(Instant::now)
                        .saturating_duration_since(Instant::now()),
                ), if due.is_some() => {
                    let now = Instant::now();
                    for id in std::mem::take(&mut pending) {
                        last_sent.insert(id.clone(), now);
                        yield id;
                    }
                    last_sent.retain(|_, at| now.duration_since(*at) < CHANGE_WINDOW);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_agent::api::ApiRequest;

    #[test]
    fn a_dropped_link_ends_all_streams_a_peer_holds() {
        let key = (AGENTS_STREAM.to_string(), "machine@goodbye".to_string());
        let kept_key = (AGENTS_STREAM.to_string(), "machine@stays".to_string());
        let stream = Arc::new(PeerStream::held_at(key.clone()));
        let kept = Arc::new(PeerStream::held_at(kept_key.clone()));
        {
            let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
            streams.insert(key, Arc::clone(&stream));
            streams.insert(kept_key.clone(), Arc::clone(&kept));
        }

        handle_link_gone("machine@goodbye");

        assert!(PeerStream::held(AGENTS_STREAM, "machine@goodbye").is_none());
        assert!(stream.abort.is_aborted());
        assert!(PeerStream::held(AGENTS_STREAM, "machine@stays").is_some());
        assert!(!kept.abort.is_aborted());
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&kept_key);
    }

    #[test]
    fn a_resubscribed_listing_replaces_the_stream_it_has() {
        let peer = "machine@list".to_string();
        let key = (AGENTS_STREAM.to_string(), peer.clone());
        let held = Arc::new(PeerStream::held_at(key.clone()));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), held.clone());

        let (_replacement, _reg) = PeerStream::replace(AGENTS_STREAM, peer.clone());

        let replaced = PeerStream::held(AGENTS_STREAM, &peer).expect("a stream is still held");
        assert!(!Arc::ptr_eq(&held, &replaced));
        assert!(held.abort.is_aborted());
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    #[test]
    fn agent_rpc_envelope_round_trips() {
        let req = AgentRpcRequest {
            id: "req-1".into(),
            request: ApiRequest::MediaRead(crate::ride::std_agent::api::MediaReadRequest {
                owner: "agent-1".into(),
                relative: "images/a.png".into(),
            }),
        };
        let raw = serde_json::to_vec(&req).expect("rpc req encodes");
        let decoded: AgentRpcRequest = serde_json::from_slice(&raw).expect("rpc req decodes");
        assert_eq!(decoded, req);
    }
}
