//! One network `handle(channel, ctx)` fans out to the slice `core_*` functions.
//! The request/response JSON shapes are the WIT `*Context` records, kept as
//! pure data types in `context.wit`.
//!
//! Two paths reach `dispatch`:
//!
//! * host `slice_call(channel, req)` → `deliver` → `handle` → `dispatch`;
//! * guest-local `guest_call(channel, ctx)` builds a `Context` and calls
//!   `dispatch` directly (no WIT `emit`, no network round-trip).
//!
//! Both carry the same JSON: request bytes under `frame`, reply under `response`.

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;

/// Read the `frame`, route to the matching `core_*`, and write `response`.
/// Called from the single `ride-network-guest::handle` export and from
/// `guest_call`. `handle` and every `core_*` are async, so we `await` directly —
/// never `block_on` (nesting an executor inside an async context is the
/// coop-budget freeze we fixed in the TUI).
pub async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    // The channel is now the single entry for every guest slice. The old typed
    // exports each started the guest-local task pump on their own (via init /
    // watch). With those gone, a slice may be the first thing that needs the
    // pump — e.g. session/Request issuing an rpc whose reader is a pumped task.
    // Start it here so no slice depends on another having run first.
    crate::platform::rt::ensure_pump_started();
    let request = ctx.get_value("frame").unwrap_or_default();
    let outcome = match channel {
        "ride-std::client::session" => call(request, crate::client::core_session).await,
        "ride-std::client::slash" => call(request, crate::client::core_slash).await,
        "ride-std::client::chat" => call(request, crate::client::core_chat).await,
        "ride-std::client::agents" => call(request, crate::client::core_agents).await,
        "ride-std::client::settings" => call(request, crate::client::core_settings).await,
        "ride-std::core::workspace-open" => call(request, crate::onion::core_workspace_open).await,
        "ride-std::core::prompt-ingest" => call(request, crate::onion::core_prompt_ingest).await,
        "ride-std::core::turn-prepare" => call(request, crate::onion::core_turn_prepare).await,
        "ride-std::core::provider-request" => {
            call(request, crate::onion::core_provider_request).await
        }
        "ride-std::core::tool-catalog" => call(request, crate::onion::core_tool_catalog).await,
        "ride-std::core::tool-execute" => call(request, crate::onion::core_tool_execute).await,
        other => {
            let err = BusError::new("not_found", format!("no slice channel `{other}`"));
            ctx.set_value(
                "error",
                serde_json::to_vec(&err)
                    .map_err(|e| e.to_string())?
                    .as_slice(),
            );
            return Ok(());
        }
    };
    match outcome {
        Ok(response) => ctx.set_value("response", response.as_slice()),
        Err(err) => {
            // Carry the full BusError (code/status/detail), not just its reason:
            // an auth refusal is a 401, and flattening it to a string loses that.
            ctx.set_value(
                "error",
                serde_json::to_vec(&err)
                    .map_err(|e| e.to_string())?
                    .as_slice(),
            );
        }
    }
    Ok(())
}

/// Whether `name` is one of the module-internal slice channels (as opposed to
/// the network channels `models`/`agents`/`rpc`/... that still route through
/// `network::handle`).
pub fn is_slice(name: &str) -> bool {
    name.starts_with("ride-std::client::") || name.starts_with("ride-std::core::")
}

/// Deserialize one request, await its core function, serialize the reply.
/// `C: Serialize + DeserializeOwned` holds for every WIT `*Context` record
/// (generated with `additional_derives: [Serialize, Deserialize]`). The records
/// are owned (no lifetimes), so a plain async generic is enough — no boxed
/// future, no explicit match arms, no `block_on`.
async fn call<C, F, Fut>(request: Vec<u8>, core: F) -> Result<Vec<u8>, BusError>
where
    C: serde::de::DeserializeOwned + serde::Serialize,
    F: FnOnce(C) -> Fut,
    Fut: std::future::Future<Output = Result<C, BusError>>,
{
    let input: C = serde_json::from_slice(&request)
        .map_err(|e| BusError::new("invalid_request", e.to_string()))?;
    let out = core(input).await?;
    serde_json::to_vec(&out).map_err(|e| BusError::internal(e.to_string()))
}

/// Guest-internal call to a slice: serialize the context into `frame`, run the
/// dispatcher in-process, and deserialize its `response`. Public signature
/// stays typed in `C`, so callers see the same `Result<C, BusError>` as before.
pub async fn guest_call<C>(channel: &str, ctx: C) -> Result<C, BusError>
where
    C: serde::de::DeserializeOwned + serde::Serialize,
{
    let frame = serde_json::to_vec(&ctx).map_err(|e| BusError::internal(e.to_string()))?;
    let c = Context::new();
    c.set_value("frame", frame.as_slice());
    dispatch(channel, &c).await.map_err(BusError::internal)?;
    if let Some(err) = c.get_value("error") {
        return serde_json::from_slice(&err).map_err(|e| BusError::internal(e.to_string()));
    }
    let raw = c
        .get_value("response")
        .ok_or_else(|| BusError::internal(format!("channel `{channel}` wrote no response")))?;
    serde_json::from_slice(&raw).map_err(|e| BusError::internal(e.to_string()))
}
