//! The ride agent wasm module: a stateless turn and compaction runner.
//!
//! The workspace renders a turn's history and owns the document; this module
//! runs what it is handed and asks for its own instructions. Five capability
//! channels replace the old per-conversation private protocol:
//!
//! * `ride-std::agent::run` — one turn, its steps reported as
//!   `AgentEventFrame`s on the caller-named sink, ending in an
//!   `AgentRunOutcome`.
//! * `ride-std::agent::compact` — fold prompts into a summary.
//! * `ride-std::agent::cancel` — stop a run by its id.
//! * `ride-std::agent::provider-delta` — the provider module's stream packets,
//!   routed into the stream their id names.
//! * `ride-std::agent::make-instruction` — the one channel the loop emits:
//!   before a run and before a compaction it asks the instructions module for
//!   the system prompt.
//!
//! `init` rebuilds nothing: every static is born empty with the instance.
//! `teardown` cancels every in-flight run as `Detached`, so the workspace
//! leaves the document as it stands and resumes the turn itself.

mod ai;
mod cancel;
mod compact;
mod instructions;
mod runner;
mod wire;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/protocol.wit", "wit"],
    world: "ride:std-agent/agent-guest@0.1.0",
    with: { "ride:std-protocol/types@0.1.0": ride_std_conversation::wit::ride::std_protocol::types },
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_protocol::agent::{AgentCancelRequest, AgentCompactRequest, AgentRunRequest};

const FRAME: &str = "frame";
const RESPONSE: &str = "response";
const RUN: &str = "ride-std::agent::run";
const COMPACT: &str = "ride-std::agent::compact";
const CANCEL: &str = "ride-std::agent::cancel";
const PROVIDER_DELTA: &str = "ride-std::agent::provider-delta";

pub struct AgentComponent;

impl exports::ride::kernel::ride_network_guest::Guest for AgentComponent {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        let frame = ctx.get_value(FRAME).unwrap_or_default();
        match channel.as_str() {
            RUN => {
                let request: AgentRunRequest = serde_json::from_slice(&frame)
                    .map_err(|err| format!("invalid run request: {err}"))?;
                reply(ctx, runner::run(request).await)
            }
            COMPACT => {
                let request: AgentCompactRequest = serde_json::from_slice(&frame)
                    .map_err(|err| format!("invalid compact request: {err}"))?;
                reply(ctx, compact::compact(request).await)
            }
            CANCEL => {
                let request: AgentCancelRequest = serde_json::from_slice(&frame)
                    .map_err(|err| format!("invalid cancel request: {err}"))?;
                cancel::cancel(&request.run_id);
                ctx.set_value(RESPONSE, b"{}".as_slice());
                Ok(())
            }
            PROVIDER_DELTA => {
                ai::provider_delta(&frame).await;
                Ok(())
            }
            other => Err(format!("no agent channel `{other}`")),
        }
    }
}

/// A bare JSON reply on the caller's context. A refusal travels back on
/// `handle`'s result, which the bus hands to the emitter as its own error.
fn reply<T: serde::Serialize>(ctx: &Context, value: T) -> Result<(), String> {
    let bytes = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    ctx.set_value(RESPONSE, bytes.as_slice());
    Ok(())
}

impl exports::ride::kernel::ride_module_guest::Guest for AgentComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        // Both the turn and the compaction hand back `Detached`, so the
        // workspace leaves the document saying it is still answering.
        cancel::detach_all();
        Ok(())
    }
}

export!(AgentComponent);
