//! This module's end of `ride-network`: the frames it writes to a link, the
//! request it makes of another module, and the callback it announces without
//! waiting for an answer.
//!
//! What arrives on the channels this instance listens on reaches it through
//! `handle`; this file is the other direction.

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

/// A callback on `channel`: nobody answers, so its failure is nobody's.
pub(crate) async fn announce(channel: &str, frame: &[u8]) {
    let ctx = Context::new();
    ctx.set_value("request", frame);
    ctx.set_value("callback", b"1".as_slice());
    let _ = ride_network_host::emit(channel.to_string(), &ctx).await;
}

/// The frames a reader holds for a channel, oldest subscription first.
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

/// Hands a frame to the readers this instance holds on `channel`.
pub(crate) fn deliver(channel: &str, text: String) {
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(readers) = heard.get_mut(channel) {
        readers.retain(|reader| reader.send(text.clone()).is_ok());
    }
}

/// Ends every subscription this instance holds but those named: a link that
/// dropped ends its streams, and a reader that reopens asks again on the next
/// one. The rpc and link-up readers are the caller's own and outlive a link.
pub(crate) fn drop_streams(keep: &[&str]) {
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    for (name, readers) in heard.iter_mut() {
        if !keep.contains(&name.as_str()) {
            readers.clear();
        }
    }
}
