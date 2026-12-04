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
    ctx.set_value("request", frame.as_bytes());
    if let Some(to) = to {
        ctx.set_value("to", to.as_bytes());
    }
    ride_network_host::emit("egress".to_string(), &ctx)
        .await
        .is_ok()
}

/// A request on `channel`, answered by whatever listener owns it: the request
/// goes out under `request` and the reply is read back from `response`. None
/// means nobody answered, which is a listener that is not mounted rather than
/// a refusal.
pub(crate) async fn call(channel: &str, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value("request", frame);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value("response"))
}

/// What a chain holds under `key`, read as text: the frame of most channels,
/// and the peer of the ones a link carries.
fn text_of(ctx: &Context, key: &str) -> String {
    ctx.get_value(key)
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default()
}

/// The `handle` every channel in `listens` arrives at: read the chain and
/// route the frame.
pub(crate) async fn handle(channel: &str, ctx: &Context) {
    route(channel, &text_of(ctx, "peer"), text_of(ctx, "request")).await;
}

/// Where a frame on `channel` goes: this instance is the daemon, and every
/// frame it reads is served off its own state.
pub(crate) async fn route(channel: &str, peer: &str, text: String) {
    crate::server::take_frame(channel, peer, text).await;
}

/// Wait on this component's monotonic clock, without yielding for a zero wait.
pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}
