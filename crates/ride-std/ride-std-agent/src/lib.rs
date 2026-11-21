//! The ride agent wasm module: the run loop an agent's conversation drives
//! — the steps, the provider stream, and the tool calls — against the
//! history its workspace keeps.
//!
//! The loop lands here whole: a boot frame (`ride-std::agent::boot`) spawns
//! one serve task per conversation, rooted in this module's own pump, and
//! every touch of the history it runs against is a frame on the wire (the
//! protocol of `docs/std-split-phase-3.md`). The conversation's commands —
//! send, interrupt, close, retain-inbox, inspect — are frames too, answered
//! by the task they drive. The provider stream opens on
//! `ride-std::provider::stream` and drains `ride-std::agent::provider-delta`;
//! tool calls go out on `ride-std::core::tool-execute` to whoever owns the
//! tool.
//!
//! Channels, all declared in this bundle's `listens`:
//!
//! * `ride-std::agent::boot` — one conversation's open: the seed, and
//!   whether a boot settles a run the document left writing.
//! * `ride-std::agent::send` / `interrupt` / `close` / `retain-inbox` /
//!   `inspect` — the conversation's commands, each answered.
//! * `ride-std::agent::provider-delta` — the provider module's packets,
//!   routed into the open stream their id names.
//!
//! `teardown` ends every serve task this instance spawned: the table goes,
//! the loops read their channels closed, and each run stops as interrupted.

mod agent;
mod ai;
mod dispatch;
mod module;
mod rt;
mod step;
mod task;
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

pub struct AgentComponent;

impl exports::ride::kernel::ride_network_guest::Guest for AgentComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        dispatch::handle(&channel, ctx).await
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for AgentComponent {
    async fn init() -> Result<(), String> {
        rt::ensure_pump_started();
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        dispatch::stop_all();
        Ok(())
    }
}

export!(AgentComponent);
