//! Peer link notification (`link/up`) and monotonic sleep for
//! `ride-std-peer`.

use std::sync::{Arc, LazyLock};
use tokio::sync::Notify;

pub(crate) const LINK_UP_CH: &str = crate::contract::channels::KERNEL_LINK_UP;

static LINK_UP: LazyLock<Arc<Notify>> = LazyLock::new(|| Arc::new(Notify::new()));

pub(crate) fn link_up() -> Arc<Notify> {
    LINK_UP.clone()
}

pub(crate) fn notify_link_up() {
    LINK_UP.notify_waiters();
}

/// Wait on this component's monotonic clock; a zero wait returns at once.
pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}
