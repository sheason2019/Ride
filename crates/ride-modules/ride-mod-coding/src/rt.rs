//! The guest-local task pump, timers, and the process spawn the tools run
//! on. The queue, the drain loop, the shapes of a wait, and the runtime a
//! guest exposes are [`ride_std_core`]'s; what this module adds is its clock —
//! the WIT-backed time and process calls, which are its own bindings.

use crate::ride::kernel::process;

ride_std_core::impl_guest_rt!(crate::wasi::clocks::monotonic_clock::wait_for);

/// Spawns `req` on the host and streams its output as it happens.
pub async fn spawn_process(
    req: process::SpawnRequest,
    stdin: Option<wit_bindgen::rt::async_support::StreamReader<String>>,
) -> Result<futures::stream::BoxStream<'static, process::ProcessEvent>, String> {
    let mut reader = process::spawn(req, stdin).await.map_err(|err| match err {
        process::SpawnError::Forbidden(message) | process::SpawnError::Failed(message) => message,
    })?;
    let stream = async_stream::stream! {
        while let Some(event) = reader.next().await {
            yield event;
        }
    };
    Ok(Box::pin(stream))
}

/// What the host says this machine is: read once, so the identity statics
/// hold the same facts every other view of this machine holds.
pub async fn refresh_host_env() {
    let env = crate::ride::kernel::sys::env().await;
    ride_std_core::identity::set_host_env(
        env.machine_code,
        env.cwd,
        env.os,
        env.arch,
        env.connect_id,
    );
}
