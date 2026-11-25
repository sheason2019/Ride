//! Pure WIT-backed timers and host identity inside `ride_std.wasm` (zero
//! native-mode compatibility shims).

use crate::ride::kernel::sys;

/// Wait on this component's monotonic clock; a zero wait returns at once.
pub async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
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
