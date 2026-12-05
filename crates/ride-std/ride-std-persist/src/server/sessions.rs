//! The `agent-events` sessions this instance serves: one per peer, reading the
//! one agent that peer selected, and writing it what the conversation moved.

use crate::store::HeldDoc;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

/// How long a burst of streaming tokens waits before being coalesced into one
/// event frame.
pub(crate) const PUSH_WINDOW: std::time::Duration = std::time::Duration::from_millis(16);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct Session {
    id: u64,
    agent_id: String,
    inbound: UnboundedSender<String>,
    _stop: watch::Sender<()>,
}

static SESSIONS: LazyLock<RwLock<HashMap<String, Session>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub(crate) fn open(agent_id: &str, peer: &str, held: Arc<HeldDoc>, query: String) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (inbound_tx, inbound_rx) = tokio::sync::mpsc::unbounded_channel();
    let (stop_tx, stop_rx) = watch::channel(());
    let mut sessions = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
    sessions.insert(
        peer.to_string(),
        Session {
            id,
            agent_id: agent_id.to_string(),
            inbound: inbound_tx,
            _stop: stop_tx,
        },
    );
    drop(sessions);
    let written_peer = peer.to_string();
    let retired_peer = peer.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        super::stream::serve(held, query, written_peer, inbound_rx, stop_rx).await;
        let mut sessions = SESSIONS.write().unwrap_or_else(|e| e.into_inner());
        if sessions
            .get(&retired_peer)
            .is_some_and(|session| session.id == id)
        {
            sessions.remove(&retired_peer);
        }
    }));
}

pub(crate) fn write(peer: &str, text: String) -> bool {
    let inbound = SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer)
        .map(|session| session.inbound.clone());
    inbound.is_some_and(|inbound| inbound.send(text).is_ok())
}

pub(crate) fn drop_agent(agent_id: &str) {
    SESSIONS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, session| session.agent_id != agent_id);
}

pub(crate) fn drop_peer(peer: &str) {
    SESSIONS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(peer);
}

pub(crate) fn every() -> Vec<(String, String)> {
    SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(peer, session)| (session.agent_id.clone(), peer.clone()))
        .collect()
}

pub(crate) fn drop_all() {
    SESSIONS.write().unwrap_or_else(|e| e.into_inner()).clear();
}
