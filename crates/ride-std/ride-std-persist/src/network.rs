//! This module's end of `ride-network`: the frames it writes to a link, the
//! request it makes of another module, and the single client-side reader slot
//! for `agent-events`.

use crate::ride::kernel::ride_network_host::{self, Context};
use std::sync::{LazyLock, Mutex};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The channel the host announces a dropped link on: `peer` names who left.
pub(crate) const LINK_GONE: &str = "link-gone";
/// The channel a client's dialer announces a fresh link on.
pub(crate) const LINK_UP_CH: &str = "link-up";
/// The channel a refused write arrives on.
pub(crate) const LINK_ERROR: &str = "link-error";

/// Woken when a fresh link opens, so a client's streams go out on it at once
/// instead of waiting out a backoff against a door that just opened.
pub(crate) fn link_up() -> std::sync::Arc<Notify> {
    static LINK_UP: LazyLock<std::sync::Arc<Notify>> =
        LazyLock::new(|| std::sync::Arc::new(Notify::new()));
    LINK_UP.clone()
}

/// Sends `frame` on `channel`, addressed to `to` when it names a peer, and
/// answers whether a wire took it.
pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    ctx.set_value("channel", channel.as_bytes());
    ctx.set_value("request", frame.as_bytes());
    if let Some(to) = to {
        ctx.set_value("to", to.as_bytes());
    }
    ride_network_host::emit(crate::channels::EGRESS.to_string(), &ctx)
        .await
        .is_ok()
}

/// A request on `channel`, answered by whatever listener owns it: the bytes
/// under `request`, the reply read back from `response`.
pub(crate) async fn call(channel: &str, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value("request", frame);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value("response"))
}

static READER: LazyLock<Mutex<Option<UnboundedSender<String>>>> =
    LazyLock::new(|| Mutex::new(None));

/// Opens the single client-side event stream reader, replacing any earlier one.
pub(crate) fn read_events() -> UnboundedReceiver<String> {
    let (tx, rx) = unbounded_channel();
    *READER.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    rx
}

/// Hands a frame from `agent-events` or `link-error` to the active client reader.
pub(crate) fn deliver_event(text: String) {
    let mut reader = READER.lock().unwrap_or_else(|e| e.into_inner());
    if reader.as_ref().is_some_and(|tx| tx.send(text).is_err()) {
        *reader = None;
    }
}

/// Ends the active client reader on `link-gone`, letting the reconnect loop reopen.
pub(crate) fn drop_events() {
    *READER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The request a chain carries, read off its context.
pub(crate) fn frame_of(ctx: &Context) -> String {
    ctx.get_value("request")
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default()
}

pub(crate) fn peer_of(ctx: &Context) -> String {
    ctx.get_value("peer")
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default()
}

/// Wait on this component's monotonic clock; a zero wait returns at once.
pub async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}
