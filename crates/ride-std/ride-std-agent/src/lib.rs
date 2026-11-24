//! The ride agent wasm module: a stateless turn and compaction runner.
//!
//! The workspace owns the conversation history; this module only runs what
//! it is handed. Three capability channels replace the old per-conversation
//! private protocol:
//!
//! * `ride-std::agent::run` — one turn, streamed back as [`AgentRunEvent`]s
//!   on the caller-named sink, ending in an [`AgentRunOutcome`].
//! * `ride-std::agent::compact` — fold a history into a summary in pieces.
//! * `ride-std::agent::cancel` — stop a run or compaction by its id.
//!
//! `ride-std::agent::provider-delta` still carries the provider module's
//! stream packets into the open stream their id names. `teardown` cancels
//! every in-flight run as `Detached` so the workspace leaves the document
//! saying `answering` for a restart to resume.

mod ai;
mod cancel;
mod compact;
mod rt;
mod runner;
mod wire;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/wasi/clocks.wit", "wit"],
    world: "ride:std-agent/agent-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

// The agent's context speaks the shared frame protocol.
ride_std_core::impl_frame_chain!(
    crate::ride::kernel::ride_network_host::Context,
    crate::ride::kernel::ride_network_host::emit
);

pub struct AgentComponent;

impl exports::ride::kernel::ride_network_guest::Guest for AgentComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            ride_std_core::channels::AGENT_RUN
            | ride_std_core::channels::AGENT_COMPACT
            | ride_std_core::channels::AGENT_CANCEL => stateless(&channel, ctx).await,
            ride_std_core::channels::AGENT_PROVIDER_DELTA => {
                crate::ai::provider_delta(ctx.get_value("frame").unwrap_or_default().as_slice())
                    .await;
                Ok(())
            }
            other => Err(format!("no agent slice channel `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for AgentComponent {
    async fn init() -> Result<(), String> {
        rt::ensure_pump_started();
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        // Both the turn and compact loops hand back `Detached`, so the
        // workspace leaves the document saying `Answering` for a restart.
        cancel::detach_all();
        Ok(())
    }
}

/// The stateless capability channels: bare JSON in `frame`, bare JSON reply
/// in `response`, a serialized `BusError` in `error` on refusal.
async fn stateless(
    channel: &str,
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    use ride_std_core::channel::{AgentCancelRequest, AgentCompactRequest, AgentRunRequest};
    crate::rt::ensure_pump_started();
    let frame = ctx.get_value("frame").unwrap_or_default();
    let reply: Result<serde_json::Value, String> = match channel {
        ride_std_core::channels::AGENT_RUN => {
            let request: AgentRunRequest = serde_json::from_slice(&frame)
                .map_err(|err| format!("invalid run request: {err}"))?;
            serde_json::to_value(runner::run(request).await).map_err(|err| err.to_string())
        }
        ride_std_core::channels::AGENT_COMPACT => {
            let request: AgentCompactRequest = serde_json::from_slice(&frame)
                .map_err(|err| format!("invalid compact request: {err}"))?;
            serde_json::to_value(compact::compact(request).await).map_err(|err| err.to_string())
        }
        ride_std_core::channels::AGENT_CANCEL => {
            let request: AgentCancelRequest = serde_json::from_slice(&frame)
                .map_err(|err| format!("invalid cancel request: {err}"))?;
            cancel::cancel(&request.run_id);
            Ok(serde_json::json!({}))
        }
        other => return Err(format!("no agent capability channel `{other}`")),
    };
    match reply {
        Ok(value) => ctx.set_value(
            "response",
            serde_json::to_vec(&value)
                .map_err(|e| e.to_string())?
                .as_slice(),
        ),
        Err(err) => ctx.set_value(
            "error",
            serde_json::to_vec(&ride_std_core::types::BusError::new("agent_refused", err))
                .map_err(|e| e.to_string())?
                .as_slice(),
        ),
    }
    Ok(())
}

export!(AgentComponent);
