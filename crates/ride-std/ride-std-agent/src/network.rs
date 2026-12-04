//! The agent's end of `ride-network`: one call out to another module's
//! channel, one request emitted to a callback sink, and the notices a link
//! leaves behind.

use crate::ride::kernel::ride_network_host::{self, Context};

/// Where the host reads what a call carries, and writes what answers it.
const REQUEST: &str = "request";
const RESPONSE: &str = "response";

/// A request on `channel`, answered by whatever listener owns it: the request
/// goes out under `request` and the reply is read back from `response`. None
/// means nobody answered, which is a listener that is not mounted rather than
/// a refusal.
pub(crate) async fn call(channel: &str, request: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value(REQUEST, request);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value(RESPONSE))
}

/// A callback request: written on its own context, marked so the bus routes it
/// to whoever opened the stream that is waiting for it.
pub(crate) async fn callback(channel: &str, request: &[u8]) {
    let ctx = Context::new();
    ctx.set_value(REQUEST, request);
    ctx.set_value("callback", b"1".as_slice());
    let _ = ride_network_host::emit(channel.to_string(), &ctx).await;
}

/// A one-way request with the `optional` mark: a listener nobody mounted is not
/// an error, and the host completes the emit without a response. What a notice
/// uses — nobody has to be listening for a screen to be told nothing.
pub(crate) async fn emit_optional(channel: &str, request: &[u8]) {
    let ctx = Context::new();
    ctx.set_value(REQUEST, request);
    ctx.set_value("optional", b"1".as_slice());
    let _ = ride_network_host::emit(channel.to_string(), &ctx).await;
}

/// A request with the `optional` mark: a hook nobody subscribed to is not an
/// error, and the host completes the emit without a response. The caller's
/// request and the answer are separate types — the hook reads the question and
/// writes the answer.
pub(crate) async fn optional<Req, Resp>(
    channel: &str,
    request: &Req,
) -> Result<Option<Resp>, String>
where
    Req: serde::Serialize,
    Resp: serde::de::DeserializeOwned,
{
    let bytes = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value(REQUEST, &bytes);
    ctx.set_value("optional", b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    match ctx.get_value(RESPONSE) {
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|err| err.to_string()),
        None => Ok(None),
    }
}
