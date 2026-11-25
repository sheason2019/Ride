//! The WIT-backed process spawn the tools run on, and the host identity this
//! module reads once at init.

use crate::ride::kernel::process;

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
