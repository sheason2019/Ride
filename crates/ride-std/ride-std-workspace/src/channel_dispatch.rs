//! One network `handle(channel, ctx)` fans out to this module's slice channels.
//! Each takes the bare JSON under `frame` and, if it answers, writes its reply
//! under `response`.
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

/// Read the `frame`, route to the matching handler, and write `response`.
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
        // One step of a run the agent module reported on the sink it was
        // handed, routed by run id into the fold writing that agent's
        // document. A callback writes no response.
        "ride-std::workspace::agent-event" => {
            crate::onion::agent_event(request.as_slice()).await;
            return Ok(());
        }
        // The agent module's image work: resolve the images a tool result
        // carries with the files and the vision this workspace knows.
        "ride-std::core::tool-result" => crate::onion::tool_result(request.as_slice())
            .await
            .map(Some),
        // Controlled host APIs for optional bundles. The core stays the only
        // holder of the document and the config file; a bundle asks, it does
        // not reach in.
        // These three take the frame's bytes as-is: each one decodes its own
        // typed request and encodes its own reply. Wrapping them in another
        // JSON layer here would hand them a `Vec<u8>` they never asked for.
        "ride-std::core::ext-state" => crate::ext_host::ext_state(request).await.map(Some),
        "ride-std::core::ext-config" => crate::ext_host::ext_config(request).await.map(Some),
        "ride-std::core::agent-ops" => crate::ext_host::agent_ops(request).await.map(Some),
        // Where an agent's files live: the persistence module asks this when a
        // client names a conversation nobody has opened here, and only this
        // crate walks the `sub-agent/` tree that answers it.
        "ride-std::persist::agent-home" => crate::onion::agent_home(request).await.map(Some),
        // What a conversation did without being asked: rows that moved, a
        // state a screen asked for, an inbox as the far end left it. A
        // callback answers nobody, so it writes no response.
        "ride-std::persist::event" => {
            crate::onion::persist_event(request).await;
            return Ok(());
        }
        // The turn loop's tool call. The workspace is the last listener on
        // this channel, so it walks the chain itself and writes its own
        // response; it is not a frame-in/response-out slice like the rest.
        "ride-std::ext::tool-execute" => {
            crate::onion::tool_execute(ctx).await?;
            return Ok(());
        }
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
        || name.starts_with("ride-std::persist::")
        || name.starts_with("ride-std::ext::")
}
