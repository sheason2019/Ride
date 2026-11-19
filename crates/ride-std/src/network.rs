//! The guest's end of `ride-network`: emitting onto a channel, and serving
//! every channel `bundle.json` declares in `listens` through one `handle`.
//!
//! Both subjects of `ride_std.wasm` run this module. A daemon hands each frame
//! to the stream its peer subscribed to; a client hands it to whichever reader
//! opened that channel. A workspace is open only in the daemon, which is what
//! tells the two apart.
//!
//! The context keys are the host's, spelled out once here:
//!
//! * inbound — `peer` is the sender's `<machine>@<connect>`, `frame` the text
//!   it sent; the host wrote both before entering the chain;
//! * outbound — a chain on `egress` carries `channel`, `frame`, and `to` (one
//!   receiver, absent to broadcast every live link). `to` is what the old
//!   `emit`'s `target` argument became.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::ride::kernel::ride_network_host::{self, Context};

pub(crate) const PEER: &str = "peer";
pub(crate) const FRAME: &str = "frame";
pub(crate) const CHANNEL: &str = "channel";
pub(crate) const TO: &str = "to";

/// The channel only the host's socket transport listens on.
const EGRESS: &str = "egress";

/// The channel the host announces a dropped link on: `peer` names who left.
pub(crate) const LINK_GONE: &str = "link-gone";

/// The last refusal the host's link dialer heard — a daemon's 401 for a
/// token it did not sign — carried to the guest on this channel whenever
/// a write finds no live link, so a request fails as the daemon answered
/// instead of as a transport timeout.
pub(crate) const LINK_ERROR: &str = "link-error";

/// The channel the client's own dialer speaks on when a link opens: nothing
/// rides the frame, the arrival is the whole of the news.
pub(crate) const LINK_UP: &str = "link-up";

/// What everything waiting on a link waits on. The dialer says a link is up
/// once, and every backoff it interrupts — a session re-subscribing, the
/// dispatch feed reopening — ends right there instead of sleeping its full
/// wait against a door that has just opened.
static LINK_UP_NOTIFY: LazyLock<Arc<Notify>> = LazyLock::new(|| Arc::new(Notify::new()));

pub(crate) fn link_up() -> Arc<Notify> {
    Arc::clone(&LINK_UP_NOTIFY)
}

/// Who reads each channel, client role: one sender per open reader.
static HEARD: LazyLock<Mutex<HashMap<String, Vec<UnboundedSender<String>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Write a frame to `to`, or to every live link when it is none, and answer
/// whether it reached a wire: a peer that is gone says `false`, which is how
/// the stream serving it learns to stop.
pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    ctx.set_value(CHANNEL, channel.as_bytes());
    ctx.set_value(FRAME, frame.as_bytes());
    if let Some(to) = to {
        ctx.set_value(TO, to.as_bytes());
    }
    ride_network_host::emit(EGRESS.to_string(), &ctx)
        .await
        .is_ok()
}

/// Listen for the frames a client's reader opened `channel` for. The receiver
/// is dropped with its reader, and the next `read` forgets it.
pub(crate) fn read(channel: &str) -> UnboundedReceiver<String> {
    let (tx, rx) = unbounded_channel();
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    let readers = heard.entry(channel.to_string()).or_default();
    // A reader whose stream ended takes its slot with it, so a channel that
    // opens and closes while no frame arrives keeps no dead senders.
    readers.retain(|reader| !reader.is_closed());
    readers.push(tx);
    rx
}

/// The `handle` every channel in `listens` arrives at: read the chain and route
/// the frame.
pub(crate) async fn handle(channel: &str, ctx: &Context) {
    let text = ctx
        .get_value(FRAME)
        .and_then(|frame| String::from_utf8(frame).ok())
        .unwrap_or_default();
    let peer = ctx
        .get_value(PEER)
        .and_then(|peer| String::from_utf8(peer).ok())
        .unwrap_or_default();
    route(channel, &peer, text).await;
}

/// Where a frame on `channel` goes: to the streams a daemon serves, or to the
/// readers a client opened. Separate from the chain so the dispatch itself is
/// testable without a host to borrow a context from.
pub(crate) async fn route(channel: &str, peer: &str, text: String) {
    if crate::server::is_serving() {
        crate::server::take_frame(channel, peer, text).await;
        return;
    }
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    // The daemon this client reads from is gone for good. A channel's reader is
    // a subscription on that link, so ending it lets its stream reopen and
    // subscribe again on the successor. `rpc` is not: one reader serves the
    // whole session and answers keep finding it across a takeover.
    // A fresh link under the client's own feet: whatever was waiting on a
    // link wakes now. The frame itself goes to the channel's readers below —
    // the session keeps one, and the refusal it can now retire retires.
    if channel == LINK_UP {
        // Every waiter, not one: on a fresh link the agents' listing, the
        // models', the conversation's and the machine's dispatch feed are
        // all backing off against the same closed door, and all of them
        // open at once. Waiters-only means a wake with nobody behind it
        // leaves no permit behind to be spent by the next break.
        link_up().notify_waiters();
    }
    if channel == LINK_GONE {
        for (name, readers) in heard.iter_mut() {
            // `rpc` and `link-up` are the session's own infrastructure
            // readers, not subscriptions on the link: they outlive the link
            // and serve the next one.
            if name != crate::platform::wire::RPC_CHANNEL && name != LINK_UP {
                readers.clear();
            }
        }
        // What was asked of the link fails with it, now rather than when each
        // ask runs out of patience: the goodbye reaches the rpc reader as a
        // cancellation it can hear, and the asking resumes on the next link.
        if let Some(readers) = heard.get_mut(crate::platform::wire::RPC_CHANNEL)
            && let Ok(text) = serde_json::to_string(&crate::view::SyncFrame::Error {
                failure: crate::platform::wire::Failure {
                    code: crate::platform::wire::LINK_GONE_FAILURE.into(),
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
    // A refusal the host's transport gave a write: the session's rpc reader
    // hears it as an error frame and fails its waiting requests with it.
    if channel == LINK_ERROR {
        if let Some(readers) = heard.get_mut(crate::platform::wire::RPC_CHANNEL) {
            readers.retain(|reader| reader.send(text.clone()).is_ok());
        }
        return;
    }
    if let Some(readers) = heard.get_mut(channel) {
        readers.retain(|reader| reader.send(text.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dropped link ends the readers that were subscriptions on it, and
    /// leaves the one session-wide `rpc` reader alone: a takeover replaces the
    /// link under a client, not the client's own request queue. What the link
    /// was asked fails with it, as the goodbye the reader hears — not as a
    /// refusal the next link would be judged by.
    #[test]
    fn a_dropped_link_ends_subscriptions_but_keeps_the_rpc_reader() {
        let mut watch = read("agent-events");
        let mut answers = read(crate::platform::wire::RPC_CHANNEL);
        futures::executor::block_on(route(LINK_GONE, "machine@abc", String::new()));
        assert!(
            watch.try_recv().is_err_and(|err| matches!(
                err,
                tokio::sync::mpsc::error::TryRecvError::Disconnected
            )),
            "a subscription reader ends with its link"
        );
        let cancelled = answers
            .try_recv()
            .ok()
            .and_then(|text| serde_json::from_str::<crate::view::SyncFrame>(&text).ok());
        assert!(
            matches!(
                cancelled,
                Some(crate::view::SyncFrame::Error { failure })
                    if failure.code == crate::platform::wire::LINK_GONE_FAILURE
            ),
            "the goodbye reaches the rpc reader as the link's cancellation"
        );
        let answer = "{\"id\":\"1\"}".to_string();
        futures::executor::block_on(route(
            crate::platform::wire::RPC_CHANNEL,
            "machine@abc",
            answer.clone(),
        ));
        assert_eq!(
            answers.try_recv().ok(),
            Some(answer),
            "an answer still reaches the session's rpc reader"
        );
    }
}
