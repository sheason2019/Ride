//! `ride-network` helpers and monotonic sleep for `ride-std-agent`.

use crate::ride::kernel::bus::{self, Delivery, RequestOptions};

pub(crate) const AGENT_EVENTS: &str = "ghcr.io/sheason2019/ride-api/agent#events";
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

pub(crate) fn frame_of(d: &Delivery) -> String {
    String::from_utf8(d.payload()).unwrap_or_default()
}

pub(crate) fn peer_of(d: &Delivery) -> String {
    d.meta().peer.unwrap_or_default()
}

pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}
