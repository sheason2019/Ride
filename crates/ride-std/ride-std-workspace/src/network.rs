//! The workspace's end of `ride-network`: every frame the daemon reads is
//! handed to the streams it serves (`server::take_frame`), and every frame a
//! stream writes goes out on `egress`.

use crate::ride::kernel::ride_network_host::Context;

/// The values a frame is made of, and the write that puts it on a wire:
/// both are `ride-std-core`'s, so a module cannot spell a frame another way.
use ride_std_core::frame::{arrived, emit_via};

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
    emit_via(channel, to, &frame, &Context::new()).await
}

/// The `handle` every channel in `listens` arrives at: read the chain and
/// route the frame.
pub(crate) async fn handle(channel: &str, ctx: &Context) {
    let (text, peer) = arrived(ctx);
    route(channel, &peer, text).await;
}

/// Where a frame on `channel` goes: this instance is the daemon, and every
/// frame it reads is served off its own state.
pub(crate) async fn route(channel: &str, peer: &str, text: String) {
    crate::server::take_frame(channel, peer, text).await;
}
