//! Pure WIT-backed async runtime, timers, wire envelopes, and host capability
//! calls inside `ride_std.wasm` (zero native-mode compatibility shims).
//! The task queue, the drain loop, the shapes of a wait, and the runtime a
//! guest exposes are [`ride_std_core`]'s; what this module adds is its clock —
//! the WIT-backed time call, which is its own binding. Process spawning moved
//! to `ride-mod-sources`, the only optional bundle with `host_exec`.

pub use crate::platform::config::{load_config, save_config};
use crate::ride::kernel::sys;
pub use ride_std_core::rt::{
    AbortGuard, TaskCancelled, TaskHandle, pump_forever, spawn, spawn_abortable,
};

ride_std_core::impl_guest_rt_with_tasks!(crate::wasi::clocks::monotonic_clock::wait_for);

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
