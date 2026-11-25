//! One network `handle(channel, ctx)` fans out to the slice `core_*` functions.
//! The request/response JSON shapes are the WIT `*Context` records, kept as
//! pure data types in `context.wit`.
//!
//! One path reaches `dispatch`: the `ride-network-guest::handle` export, which
//! every slice frame arrives on — a caller's `emit` on the slice's channel, or
//! the host's `slice_call(channel, req)` → `deliver` → `handle` for a native
//! caller. There is no in-process shortcut: a call made without a chain would
//! reach no middleware, so a plugin could not wrap a slice it could not see.
//!
//! The chain carries the same JSON either way: request bytes under `frame`,
//! reply under `response`.

use crate::ride::kernel::ride_network_host::Context;

/// Read the `frame`, route to the matching `core_*`, and write `response`.
/// Called from the single `ride-network-guest::handle` export. `handle` and
/// every `core_*` are async, so we `await` directly — never `block_on`
/// (nesting an executor inside an async context is the coop-budget freeze we
/// fixed in the TUI).
pub async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    let request = ctx.get_value("frame").unwrap_or_default();
    let outcome = match channel {
        // Increments of a dispatched call's output, from the machine module:
        // folded into the conversation while the call still runs. No response
        // is written.
        "ride-std::workspace::tool-output" => {
            crate::onion::tool_output(request.as_slice()).await;
            return Ok(());
        }
        // The provider's stream packets, routed by stream id into the turn
        // loop that opened them. The loop itself now lives here, in process.
        "ride-std::workspace::provider-delta" => {
            crate::workspace::agent::ai::provider_delta(request.as_slice()).await;
            return Ok(());
        }
        // Controlled host APIs for optional bundles. The core stays the only
        // holder of the document and the config file; a bundle asks, it does
        // not reach in.
        // These three take the frame's bytes as-is: each one decodes its own
        // typed request and encodes its own reply. Wrapping them in another
        // JSON layer here would hand them a `Vec<u8>` they never asked for.
        "ride-std::core::ext-state" => crate::ext_host::ext_state(request).await.map(Some),
        "ride-std::core::ext-config" => crate::ext_host::ext_config(request).await.map(Some),
        "ride-std::core::agent-ops" => crate::ext_host::agent_ops(request).await.map(Some),
        other => return Err(format!("no slice channel `{other}`")),
    };
    match outcome {
        // Only a listener that answered writes a response. One that passed
        // the frame down has already had its `response` written by whoever
        // took it, and must not overwrite it.
        Ok(Some(response)) => ctx.set_value("response", response.as_slice()),
        Ok(None) => {}
        // The emitter's failure is this listener's failure: `handle` returns
        // it verbatim and the caller sees it on `emit`'s result.
        Err(err) => return Err(err),
    }
    Ok(())
}

/// Whether `name` is one of the module-internal slice channels (as opposed to
/// the network channels `models`/`agents`/`rpc`/... that still route through
/// `network::handle`).
pub fn is_slice(name: &str) -> bool {
    name.starts_with("ride-std::core::")
        || name.starts_with("ride-std::workspace::")
        || name.starts_with("ride-std::ext::")
}
