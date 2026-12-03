//! The agent's end of `ride-network`: one call out to another module's
//! channel, one frame emitted to a callback sink, and the notices a link
//! leaves behind.

use crate::ride::kernel::ride_network_host::{self, Context};

/// A request on `channel`, answered by whatever listener owns it: the frame
/// goes out under `frame` and the reply is read back from `response`. None
/// means nobody answered, which is a listener that is not mounted rather than
/// a refusal.
pub(crate) async fn call(channel: &str, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value("frame", frame);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value("response"))
}

/// A callback frame: written on its own context, marked so the bus routes it to
/// whoever opened the stream that is waiting for it.
pub(crate) async fn callback(channel: &str, frame: &[u8]) {
    let ctx = Context::new();
    ctx.set_value("frame", frame);
    ctx.set_value("callback", b"1".as_slice());
    let _ = ride_network_host::emit(channel.to_string(), &ctx).await;
}

/// A one-way frame with the `optional` mark: a listener nobody mounted is not
/// an error, and the host completes the emit without a response. What a notice
/// uses — nobody has to be listening for a screen to be told nothing.
pub(crate) async fn emit_optional(channel: &str, frame: &[u8]) {
    let ctx = Context::new();
    ctx.set_value("frame", frame);
    ctx.set_value("optional", b"1".as_slice());
    let _ = ride_network_host::emit(channel.to_string(), &ctx).await;
}

/// A frame with the `optional` mark: a hook nobody subscribed to is not an
/// error, and the host completes the emit without a response.
pub(crate) async fn optional<T>(channel: &str, payload: &T) -> Result<Option<T>, String>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Clone,
{
    let frame = serde_json::to_vec(payload).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value("frame", &frame);
    ctx.set_value("optional", b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|err| err.to_string()),
        None => Ok(None),
    }
}

/// Ask the optional hooks on `channel` to contribute to `payload`; with none
/// mounted the caller's own value stands.
pub(crate) async fn extend<T>(channel: &str, payload: &T) -> T
where
    T: serde::Serialize + serde::de::DeserializeOwned + Clone,
{
    optional(channel, payload)
        .await
        .unwrap_or_else(|_| None)
        .unwrap_or_else(|| payload.clone())
}
