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
use ride_std_core::frame::{
    call, call_as, decode, emit_slice as emit_slice_via, refuse as refuse_bytes,
};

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
        "ride-std::core::workspace-open" => call(request, crate::onion::core_workspace_open)
            .await
            .map(Some),
        "ride-std::core::prompt-ingest" => call(request, crate::onion::core_prompt_ingest)
            .await
            .map(Some),
        "ride-std::core::turn-prepare" => call(request, crate::onion::core_turn_prepare)
            .await
            .map(Some),
        // The catalog is a chain, not a slice: this listener writes its own
        // half, `next` lets the machine module append its tools, and the
        // merged catalog is what answers.
        "ride-std::core::tool-catalog" => {
            crate::onion::catalog_listener(ctx).await?;
            return Ok(());
        }

        // The agent module's loop, against the history this crate keeps: one
        // change to the history (kept, answered), one live event of the run
        // (fanned out, unanswered), the turn's configuration (resolved here),
        // and the image work a request needs (done where the files are). A
        // frame for a conversation this instance has not opened is not ours:
        // during a swap it belongs to the instance still draining, and the
        // chain carries it there.
        "ride-std::agent::history" => forward_agent(ctx, &request, agent_of, history).await,
        "ride-std::agent::event" => {
            // An event mirrors nothing: it is fanned out and left
            // unanswered, so neither path writes a `response`. Handled here,
            // `event` produces the empty buffer that says so; passed down the
            // chain, the listener that took the frame writes its own — and
            // wrapping that `None` into an empty one would overwrite it. Both
            // paths therefore end without writing anything.
            match forward_agent(ctx, &request, agent_of, event).await {
                Ok(_) => return Ok(()),
                Err(err) => {
                    refuse(ctx, err)?;
                    return Ok(());
                }
            }
        }
        "ride-std::agent::config" => forward_agent(ctx, &request, agent_of, config).await,
        "ride-std::agent::image-resolve" => {
            forward_agent(ctx, &request, agent_of, image_resolve).await
        }
        "ride-std::agent::image-place" => forward_agent(ctx, &request, agent_of, image_place).await,
        // The workspace's own half of the tool onion: the loop in the agent
        // module emits every call on `ride-std::core::tool-execute`; the
        // machine module's listener passes what it does not own along, and
        // what lands here runs on the workspace's tools — unless this
        // instance never built that agent's tools, and the call belongs to
        // the instance that did (the one still draining, across a swap).
        "ride-std::core::tool-execute" => {
            forward_agent(ctx, &request, tools_of, tool_execute).await
        }
        // Increments of a dispatched call's output, from the machine module:
        // folded into the conversation while the call still runs. No response
        // is written.
        "ride-std::workspace::tool-output" => {
            crate::onion::tool_output(request.as_slice()).await;
            return Ok(());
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
        || name.starts_with("ride-std::agent::")
}

/// Write a refusal onto the chain: the whole `BusError`, so the code, the
/// status, and the detail all reach whoever asked.
fn refuse(ctx: &Context, err: BusError) -> Result<(), String> {
    ctx.set_value("error", refuse_bytes(&err)?.as_slice());
    Ok(())
}

/// The agent a frame names, when this instance knows the conversation: the
/// `agent_id` every frame of the agent module's protocol carries.
fn agent_of(request: &[u8]) -> Option<String> {
    let agent_id: Option<String> =
        serde_json::from_slice(request)
            .ok()
            .and_then(|value: serde_json::Value| {
                value
                    .get("agent_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            });
    agent_id.filter(|id| crate::onion::serves_agent(id))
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
async fn history(bytes: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as(bytes, crate::onion::agent_history).await
}

async fn event(bytes: Vec<u8>) -> Result<Vec<u8>, BusError> {
    let notice: ride_std_core::channel::AgentEventNotice = decode::<_, BusError>(&bytes)?;
    crate::onion::agent_event(notice).await?;
    Ok(Vec::new())
}

async fn config(bytes: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as(bytes, crate::onion::agent_config).await
}

async fn image_resolve(bytes: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as(bytes, crate::onion::agent_image_resolve).await
}

async fn image_place(bytes: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as(bytes, crate::onion::agent_image_place).await
}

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
