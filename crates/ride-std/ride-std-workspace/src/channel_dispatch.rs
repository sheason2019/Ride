//! One network `handle(channel, ctx)` fans out to this module's slice channels.
//! Each takes the bare JSON under `request` and, if it answers, writes its reply
//! under `response`.
//!
//! One path reaches `dispatch`: the `ride-network-guest::handle` export, which
//! every slice frame arrives on — a caller's `emit` on the slice's channel, or
//! the host's `slice_call(channel, req)` → `deliver` → `handle` for a native
//! caller. There is no in-process shortcut: a call made without a chain would
//! reach no middleware, so a plugin could not wrap a slice it could not see.
//!
//! The chain carries the same JSON either way: request bytes under `request`,
//! reply under `response`.

use crate::ride::kernel::ride_network_host::Context;

/// Read the `request`, route to the matching handler, and write `response`.
/// Called from the single `ride-network-guest::handle` export. `handle` and
/// every `core_*` are async, so we `await` directly — never `block_on`.
pub async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    let request = ctx.get_value("request").unwrap_or_default();
    let outcome = match channel {
        // Controlled host APIs for optional bundles. The core stays the only
        // holder of the config file and the agent channel; a bundle asks, it
        // does not reach in.
        "ride-std::core::ext-state" => crate::ext_host::ext_state(request).await.map(Some),
        "ride-std::core::ext-config" => crate::ext_host::ext_config(request).await.map(Some),
        "ride-std::core::agent-ops" => crate::ext_host::agent_ops(request).await.map(Some),
        // A watched sub-agent's task ending: the callback posts the notice back
        // to the parent that assigned it. A callback answers nobody, so it
        // writes no response.
        "ride-std::workspace::sub-agent-finish" => {
            crate::onion::watch_finish(request.as_slice()).await;
            return Ok(());
        }
        // The agent module asking for the provider table this instance owns,
        // before anything pushed one.
        "ride-std::workspace::providers" => {
            let answer = crate::server::answer_providers().await?;
            ctx.set_value("response", answer.as_slice());
            return Ok(());
        }
        // One agent moved: re-read its row into the listing's stream.
        "ride-std::agent::changed" => {
            crate::server::agent_changed(request.as_slice()).await;
            return Ok(());
        }
        // The catalog the agent's loop asks for before a run: the bundles' own
        // tools, the machine tools, then this module's four.
        "ride-std::ext::tool-catalog" => {
            crate::onion::tool_catalog(ctx).await?;
            return Ok(());
        }
        // The turn loop's tool call. The workspace is the last listener on this
        // channel, so it walks the chain itself and writes its own response; it
        // is not a frame-in/response-out slice like the rest.
        "ride-std::ext::tool-execute" => {
            crate::onion::tool_execute(ctx).await?;
            return Ok(());
        }
        other => return Err(format!("no slice channel `{other}`")),
    };
    match outcome {
        // Only a listener that answered writes a response. One that passed the
        // frame down has already had its `response` written by whoever took it,
        // and must not overwrite it.
        Ok(Some(response)) => ctx.set_value("response", response.as_slice()),
        Ok(None) => {}
        // The emitter's failure is this listener's failure: `handle` returns it
        // verbatim and the caller sees it on `emit`'s result.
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
        || name.starts_with("ride-std::agent::")
        || name.starts_with("ride-std::ext::")
}
