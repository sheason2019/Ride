//! Outbound `ride-network` frame emission and event publishing for `ride-std-provider`.

use crate::ride::kernel::bus::{self, RequestOptions};

pub(crate) const LINK_GONE: &str = "host/kernel#link/gone";
pub(crate) const LINK_ERROR: &str = "host/kernel#link/error";

pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let Ok(payload) = serde_json::to_vec(&serde_json::json!({
        "channel": channel,
        "to": to,
        "body": frame,
    })) else {
        return false;
    };
    bus::request(
        "host/kernel#egress".to_string(),
        payload,
        RequestOptions {
            allow_draining: false,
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
