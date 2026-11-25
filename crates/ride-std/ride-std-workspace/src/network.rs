//! The workspace's end of `ride-network`: every frame the daemon reads is
//! handed to the streams it serves (`server::take_frame`), and every frame a
//! stream writes goes out on `egress`.

use crate::ride::kernel::ride_network_host::{self, Context};

/// The channel the host announces a dropped link on: `peer` names who left.
/// The goodbye a stream's goodbye-keeping handlers read.
pub(crate) const LINK_GONE: &str = "link-gone";
/// A dial the transport refused. It is a refusal for a write, not a stream
/// frame: the session already heard it on its own channel, so this only needs
/// to be logged and ignored rather than opening a `PeerStream` that 404s.
pub(crate) const LINK_ERROR: &str = "link-error";

/// Write a frame to `to`, or to every live link when it is none, and answer
/// whether it reached a wire: a peer that is gone says `false`, which is how
/// the stream serving it learns to stop.
pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    ctx.set_value("channel", channel.as_bytes());
    ctx.set_value("frame", frame.as_bytes());
    if let Some(to) = to {
        ctx.set_value("to", to.as_bytes());
    }
    ride_network_host::emit("egress".to_string(), &ctx)
        .await
        .is_ok()
}

/// The `handle` every channel in `listens` arrives at: read the chain and
/// route the frame.
pub(crate) async fn handle(channel: &str, ctx: &Context) {
    let text = ctx
        .get_value("frame")
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default();
    let peer = ctx
        .get_value("peer")
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default();
    route(channel, &peer, text).await;
}

/// Where a frame on `channel` goes: this instance is the daemon, and every
/// frame it reads is served off its own state.
pub(crate) async fn route(channel: &str, peer: &str, text: String) {
    crate::server::take_frame(channel, peer, text).await;
}
