//! The `agent-events` sessions this instance serves: one per peer, reading the
//! one agent that peer selected, and writing it what the conversation moved.
//!
//! A subscribe opens a session — always a fresh one, replacing whatever that
//! peer held: a stream kept from an earlier link would answer a reader that
//! redialed into an inbox nobody reads any more. A frame carrying a `type` is a
//! write for the session that peer holds, and a link's goodbye ends it.
//!
//! This lives with the persistence module, not the workspace, because the
//! stream is the conversation's own wire: the frames it hands out carry the
//! document's bytes, and they must not cross the bus to be sent.

use futures::StreamExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};
use tokio::sync::mpsc::UnboundedSender;

/// How long a burst of local writes waits before they are exported as one
/// update: a stream writing a token at a time is one frame a window.
pub(crate) const PUSH_WINDOW: std::time::Duration = std::time::Duration::from_millis(16);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct Session {
    id: u64,
    agent_id: String,
    /// What the peer wrote, handed to the reader that applies it.
    inbound: UnboundedSender<String>,
    abort: futures::future::AbortHandle,
}

static SESSIONS: LazyLock<RwLock<HashMap<String, Session>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Serves `frames` as `peer`'s session for `agent_id`, handing what the peer
/// writes to `inbound`. Always a fresh session: whatever the peer held for
/// another agent stops, and its reader reopens.
pub(crate) fn open(
    agent_id: &str,
    peer: &str,
    frames: impl futures::Stream<Item = String> + Send + 'static,
    inbound: UnboundedSender<String>,
) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let mut sessions = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = sessions.remove(peer) {
        old.abort.abort();
    }
    let (abort, registration) = futures::future::AbortHandle::new_pair();
    sessions.insert(
        peer.to_string(),
        Session {
            id,
            agent_id: agent_id.to_string(),
            inbound,
            abort,
        },
    );
    drop(sessions);
    let written_peer = peer.to_string();
    let retired_peer = peer.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let serving = async move {
            let mut frames = Box::pin(frames);
            while let Some(text) = frames.next().await {
                if !crate::network::emit(crate::channels::AGENT_EVENTS, Some(&written_peer), text)
                    .await
                {
                    return;
                }
            }
        };
        let _ = futures::future::Abortable::new(serving, registration).await;
        let mut sessions = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
        if sessions
            .get(&retired_peer)
            .is_some_and(|session| session.id == id)
        {
            sessions.remove(&retired_peer);
        }
    }));
}

/// Hands a frame the peer wrote to the reader of the session it holds.
pub(crate) fn write(peer: &str, text: String) -> bool {
    let inbound = SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer)
        .map(|session| session.inbound.clone());
    inbound.is_some_and(|inbound| inbound.send(text).is_ok())
}

/// Ends one agent's sessions, across every peer.
pub(crate) fn drop_agent(agent_id: &str) {
    abort_where(|session| session.agent_id == agent_id);
}
/// Ends `peer`'s session: a link that dropped stops serving, and its reader
/// reopens on the next one.
pub(crate) fn drop_peer(peer: &str) {
    let mut sessions = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
    if let Some(taken) = sessions.remove(peer) {
        taken.abort.abort();
    }
}

fn abort_where(matched: impl Fn(&Session) -> bool) {
    let mut sessions = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
    let peers: Vec<String> = sessions
        .iter()
        .filter(|(_, session)| matched(session))
        .map(|(peer, _)| peer.clone())
        .collect();
    let taken: Vec<Session> = peers
        .into_iter()
        .filter_map(|peer| sessions.remove(&peer))
        .collect();
    drop(sessions);
    for session in taken {
        session.abort.abort();
    }
}

/// Every session this instance serves, as the agent each reads and the peer
/// reading it: what a teardown says goodbye on.
pub(crate) fn every() -> Vec<(String, String)> {
    SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(peer, session)| (session.agent_id.clone(), peer.clone()))
        .collect()
}

/// Ends every session this instance serves, across every peer: what a teardown
/// leaves behind once it has said goodbye on each.
pub(crate) fn drop_all() {
    abort_where(|_| true);
}
