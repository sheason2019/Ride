//! Outbound `ride-network` frame emission and event publishing for `ride-std-provider`.

use crate::ride::kernel::bus::{self, CallOptions, Context};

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

pub(crate) async fn publish(channel: &str, bytes: Vec<u8>) -> Result<(), String> {
    bus::publish(channel.to_string(), bytes, None).await
}
