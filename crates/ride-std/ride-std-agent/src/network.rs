//! `ride-network` helpers and monotonic sleep for `ride-std-agent`.

use crate::ride::kernel::bus::{self, CallOptions, Context};

pub(crate) const AGENT_EVENTS: &str = "agent-events";
pub(crate) const LINK_GONE: &str = "link-gone";
pub(crate) const LINK_ERROR: &str = "link-error";

pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    ctx.set_attr("channel", channel.as_bytes());
    ctx.set_request(frame.as_bytes());
    if let Some(to) = to {
        ctx.set_attr("to", to.as_bytes());
    }
    bus::call(
        "egress".to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    .is_ok()
}

pub(crate) fn frame_of(ctx: &Context) -> String {
    String::from_utf8(ctx.request()).unwrap_or_default()
}

pub(crate) fn peer_of(ctx: &Context) -> String {
    ctx.meta().peer.unwrap_or_default()
}

pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}
