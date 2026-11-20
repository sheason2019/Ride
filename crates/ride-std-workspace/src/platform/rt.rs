//! Pure WIT-backed async runtime, timers, wire envelopes, and host capability
//! calls inside `ride_std.wasm` (zero native-mode compatibility shims).
//! The task queue, the drain loop, the shapes of a wait, and the runtime a
//! guest exposes are [`ride_std_core`]'s; what this module adds is its clock —
//! the WIT-backed time and process calls, which are its own bindings.

pub use crate::platform::config::{load_config, save_config};
use crate::ride::kernel::{process, sys};
use futures::stream::BoxStream;
pub use ride_std_core::rt::{
    AbortGuard, TaskCancelled, TaskHandle, pump_forever, spawn, spawn_abortable,
};

ride_std_core::impl_guest_rt_with_tasks!(crate::wasi::clocks::monotonic_clock::wait_for);

pub async fn spawn_process(
    req: process::SpawnRequest,
    stdin: Option<wit_bindgen::rt::async_support::StreamReader<String>>,
) -> Result<BoxStream<'static, process::ProcessEvent>, String> {
    let mut reader = process::spawn(req, stdin)
        .await
        .map_err(|err| err.message)?;
    let stream = async_stream::stream! {
        while let Some(event) = reader.next().await {
            yield event;
        }
    };
    Ok(Box::pin(stream))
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
