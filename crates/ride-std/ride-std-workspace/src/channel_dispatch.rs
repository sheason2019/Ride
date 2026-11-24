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

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;

/// The frame shapes and the moves on them are `ride-std-core`'s: every module
/// that speaks a chain reads a request, writes a reply, and treats a refusal
/// the same way, and one copy of those rules is the one that cannot drift.
use ride_std_core::frame::{call, emit_slice as emit_slice_via, refuse as refuse_bytes};

/// Read the `frame`, route to the matching `core_*`, and write `response`.
/// Called from the single `ride-network-guest::handle` export. `handle` and
/// every `core_*` are async, so we `await` directly — never `block_on`
/// (nesting an executor inside an async context is the coop-budget freeze we
/// fixed in the TUI).
pub async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    // A slice may be the first thing that needs the pump — start it here so
    // no slice depends on another having run first.
    crate::platform::rt::ensure_pump_started();
    let request = ctx.get_value("frame").unwrap_or_default();
    let outcome = match channel {
        // The client domain slices live in the client module
        // (`ride_std_client.wasm`); a frame on one of their channels never
        // lands here.
        ride_std_core::channels::CORE_PROMPT_INGEST => {
            call(request, crate::onion::core_prompt_ingest)
                .await
                .map(Some)
        }
        ride_std_core::channels::CORE_TURN_PREPARE => {
            call(request, crate::onion::core_turn_prepare)
                .await
                .map(Some)
        }
        // The catalog is a chain, not a slice: this listener writes its own
        // half, `next` lets the machine module append its tools, and the
        // merged catalog is what answers.
        ride_std_core::channels::CORE_TOOL_CATALOG => {
            crate::onion::catalog_listener(ctx).await?;
            return Ok(());
        }
        ride_std_core::channels::CORE_MAKE_INSTRUCTION => {
            crate::onion::instruction_listener(ctx).await?;
            return Ok(());
        }

        // The workspace's own half of the tool onion: the loop in the agent
        // module emits every call on `ride-std::core::tool-execute`; the
        // machine module's listener passes what it does not own along, and
        // what lands here runs on the workspace's tools — unless this
        // instance never built that agent's tools, and the call belongs to
        // the instance that did (the one still draining, across a swap).
        ride_std_core::channels::CORE_TOOL_EXECUTE => {
            forward_agent(ctx, &request, tools_of, tool_execute).await
        }
        // Increments of a dispatched call's output, from the machine module:
        // folded into the conversation while the call still runs. No response
        // is written.
        ride_std_core::channels::WORKSPACE_TOOL_OUTPUT => {
            crate::onion::tool_output(request.as_slice()).await;
            return Ok(());
        }
        // Streamed events of a stateless agent run: folded into the document
        // that owns the run. No response is written.
        ride_std_core::channels::WORKSPACE_AGENT_EVENT => {
            crate::workspace::conversation::journal::fold_agent_event(request.as_slice()).await;
            return Ok(());
        }
        // Controlled host APIs for optional bundles. The core stays the only
        // holder of the document and the config file; a bundle asks, it does
        // not reach in.
        ride_std_core::channels::CORE_EXT_STATE => {
            call(request, crate::ext_host::ext_state).await.map(Some)
        }
        ride_std_core::channels::CORE_EXT_CONFIG => {
            call(request, crate::ext_host::ext_config).await.map(Some)
        }
        ride_std_core::channels::CORE_AGENT_OPS => {
            call(request, crate::ext_host::agent_ops).await.map(Some)
        }
        other => {
            refuse(
                ctx,
                BusError::new("not_found", format!("no slice channel `{other}`")),
            )?;
            return Ok(());
        }
    };
    match outcome {
        // Only a listener that answered writes a response. One that passed
        // the frame down has already had its `response` written by whoever
        // took it, and must not overwrite it.
        Ok(Some(response)) => ctx.set_value("response", response.as_slice()),
        Ok(None) => {}
        // Carry the full BusError (code/status/detail), not just its reason:
        // an auth refusal is a 401, and flattening it to a string loses that.
        Err(err) => refuse(ctx, err)?,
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

/// Write a refusal onto the chain: the whole `BusError`, so the code, the
/// status, and the detail all reach whoever asked.
fn refuse(ctx: &Context, err: BusError) -> Result<(), String> {
    ctx.set_value("error", refuse_bytes(&err)?.as_slice());
    Ok(())
}

/// The agent a tool call names, when this instance built its tools.
fn tools_of(request: &[u8]) -> Option<String> {
    let agent_id: Option<String> =
        serde_json::from_slice(request)
            .ok()
            .and_then(|value: serde_json::Value| {
                value
                    .get("agent_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            });
    agent_id.filter(|id| crate::onion::serves_agent_tools(id))
}

// The agent channels' answers, each spelling only the work it does: the
// frame shape and the pass-down rule are `forward_agent`'s.

async fn tool_execute(bytes: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call(bytes, crate::onion::core_tool_execute).await
}

/// One agent frame, answered here when this instance owns the conversation and
/// handed down the chain when it does not. `owns` is the question the channel
/// asks — the agent's history, or its tools — so the five channels that need
/// it spell it once.
async fn forward_agent<F, Fut>(
    ctx: &crate::ride::kernel::ride_network_host::Context,
    request: &[u8],
    owns: fn(&[u8]) -> Option<String>,
    answer: F,
) -> Result<Option<Vec<u8>>, BusError>
where
    F: FnOnce(Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, BusError>>,
{
    forward_or(ctx, request, owns(request), answer).await
}

/// Answer a frame here, or pass it down the chain. A frame this instance
/// cannot serve — a conversation it has not opened — belongs to whoever
/// did; the chain's next listener is that one during a swap, and nothing
/// beyond, so the pass-on ends the chain either way.
async fn forward_or<F, Fut>(
    ctx: &Context,
    request: &[u8],
    ours: Option<String>,
    answer: F,
) -> Result<Option<Vec<u8>>, BusError>
where
    F: FnOnce(Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, BusError>>,
{
    match ours {
        Some(_) => answer(request.to_vec()).await.map(Some),
        None => {
            // Not ours: the chain's next listener is whoever opened the
            // conversation (the instance still draining, across a swap). It
            // answers by writing the chain's `response` itself, so there is
            // nothing for this listener to answer with — and answering with
            // an empty buffer would overwrite the frame that did.
            ctx.next().await?;
            Ok(None)
        }
    }
}

/// Ask one of this crate's own slices, over the bus.
///
/// The frame goes out through `emit` and the answer comes back off the same
/// chain, so every listener between here and the slice sees it — which is the
/// point: an interceptor that patches a turn's model, or the prompt a turn
/// carries, can only patch what travels. A call made in process would open no
/// chain and reach no middleware.
pub async fn emit_slice<C>(channel: &str, ctx: C) -> Result<C, BusError>
where
    C: serde::de::DeserializeOwned + serde::Serialize,
{
    let chain = Context::new();
    emit_slice_via(channel, &ctx, &chain).await
}
