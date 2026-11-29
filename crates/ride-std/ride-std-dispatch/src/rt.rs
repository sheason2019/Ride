//! The WIT-backed process spawn the tools run on.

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
