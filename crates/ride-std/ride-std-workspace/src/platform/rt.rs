//! Pure WIT-backed timers and host identity inside `ride_std.wasm` (zero
//! native-mode compatibility shims). Process spawning moved to
//! `ride-mod-sources`, the only optional bundle with `host_exec`.

pub use crate::platform::config::{load_config, save_config};
use crate::ride::kernel::sys;

/// Wait on this component's monotonic clock, without yielding for a zero wait.
pub async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

pub async fn refresh_host_env() {
    let env = sys::env().await;
    ride_std_core::identity::set_host_env(
        env.machine_code,
        env.cwd,
        env.os,
        env.arch,
        env.connect_id,
    );
}
