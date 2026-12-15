//! The client's half of the network: every channel in `listens` lands here,
//! and each frame goes to the readers the session holds for its channel. A
//! link's goodbye ends the subscriptions but not the session's own `rpc`
//! reader — a takeover replaces the link under a client, not the requests it
//! has asked.

use crate::ride::kernel::bus::{self, Context};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The channels a link's goodbye ends, and the ones it leaves.
const LINK_GONE: &str = "link-gone";
pub(crate) const LINK_UP_CH: &str = "link-up";
const LINK_ERROR: &str = "link-error";

pub(crate) fn link_up() -> Arc<Notify> {
    static LINK_UP: LazyLock<Arc<Notify>> = LazyLock::new(|| Arc::new(Notify::new()));
    LINK_UP.clone()
}

/// Sends `frame` on `channel`, addressed to `to` when it names a peer. What
/// the socket transport answers with is whether the write was carried; a
/// client that learns a link is gone asks again on the next one.
pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    for (key, bytes) in [
        ("channel", channel.as_bytes()),
        ("request", frame.as_bytes()),
    ] {
        ctx.set_value(key, bytes);
    }
    if let Some(target) = to {
        ctx.set_value("to", target.as_bytes());
    }
    bus::emit("egress".to_string(), &ctx).await.is_ok()
}

/// The frames a session holds a reader for, oldest subscriptions first.
pub(crate) fn read(channel: &str) -> UnboundedReceiver<String> {
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = unbounded_channel();
    let readers = heard.entry(channel.to_string()).or_default();
    readers.retain(|reader| !reader.is_closed());
    readers.push(tx);
    rx
}

static HEARD: LazyLock<Mutex<Heard>> = LazyLock::new(|| Mutex::new(Heard::default()));
type Heard = std::collections::HashMap<String, Vec<UnboundedSender<String>>>;

/// The `handle` every channel in `listens` arrives at: read the chain and
/// route the frame.
pub(crate) async fn handle(channel: &str, ctx: &Context) {
    let text = ctx
        .get_value("request")
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default();
    let peer = ctx
        .get_value("peer")
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default();
    route(channel, &peer, text).await;
}

/// Where a frame on `channel` goes: the persistence module's events to the one
/// client this instance holds, every other frame to the readers the session
/// keeps for it. A client instance reads frames; nothing here serves them.
pub(crate) async fn route(channel: &str, _peer: &str, text: String) {
    // What the persistence module says a document did: the one reader is the
    // client's own, and it turns the frame into the move a screen applies.
    if channel == crate::protocol::persist::EVENT_CHANNEL {
        crate::client::daemon_client::on_event(text);
        return;
    }
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    // The daemon this client reads from is gone for good. A channel's reader
    // is a subscription on that link, so ending it lets its stream reopen and
    // subscribe again on the successor. `rpc` is not: one reader serves the
    // whole session and answers keep finding it across a takeover.
    if channel == LINK_UP_CH {
        // Every waiter, not one: on a fresh link the agents' listing, the
        // models', the conversation's and the machine's dispatch feed are
        // all backing off against the same closed door, and all of them
        // open at once. Waiters-only means a wake with nobody behind it
        // leaves no permit behind to be spent by the next break.
        link_up().notify_waiters();
    }
    if channel == LINK_GONE {
        for (name, readers) in heard.iter_mut() {
            if name != crate::protocol::wire::RPC_CHANNEL
                && name != crate::protocol::wire::AGENT_RPC_CHANNEL
                && name != LINK_UP_CH
            {
                readers.clear();
            }
        }
        if let Some(readers) = heard.get_mut(crate::protocol::wire::RPC_CHANNEL)
            && let Ok(text) = serde_json::to_string(&crate::protocol::wire::StreamError::Error {
                failure: crate::protocol::wire::Failure {
                    code: crate::protocol::wire::LINK_GONE_FAILURE.into(),
                    message: "the connection carrying this request dropped".into(),
                    status: None,
                    detail: None,
                },
            })
        {
            readers.retain(|reader| reader.send(text.clone()).is_ok());
        }
        return;
    }
    if channel == LINK_ERROR {
        if let Some(readers) = heard.get_mut(crate::protocol::wire::RPC_CHANNEL) {
            readers.retain(|reader| reader.send(text.clone()).is_ok());
        }
        return;
    }
    if let Some(readers) = heard.get_mut(channel) {
        readers.retain(|reader| reader.send(text.clone()).is_ok());
    }
}

/// Wait on this component's monotonic clock; a zero wait returns at once.
pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}
