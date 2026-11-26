//! Pure WIT-backed timers inside `ride_std_workspace.wasm` (zero native-mode compatibility
//! shims). Process spawning moved to `ride-mod-sources`, the only optional
//! bundle with `host_exec`.

pub use crate::platform::config::{load_config, save_config};

/// Wait on this component's monotonic clock, without yielding for a zero wait.
pub async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}
