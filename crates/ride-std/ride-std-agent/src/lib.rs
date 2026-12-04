//! The agent module: the turn loop, the conversation documents, the agent rows
//! and their media — everything one ride keeps per agent, on the daemon's side.
//!
//! A wasm module cannot link another, so what used to be a conversation crate
//! and a workspace's agent half are one module now:
//!
//! * the **agent entity** — `agents/<id>/agent.json`, its media, its live
//!   state — answered to the workspace over `ride-std::agent::api`;
//! * the **turn** — the queue, the loop, the fold, the recovery breaker, over
//!   one Loro document per agent that `ride-std-persist` keeps;
//! * the **channels** other modules still speak: `make-instruction` to the
//!   instructions module, `tool-execute` to every tool owner, `provider-delta`
//!   from the provider, and `agent-home` from the persistence module.
//!
//! `init` decides cold from hot by the orchestrator's `connect_id`: a cold boot
//! repairs the runs a dead process left busy, a hot swap leaves them to the
//! instance that is still answering.

mod agents;
mod ai;
mod api;
mod cancel;
mod compact;
mod config;
mod doc;
mod engine;
mod lifecycle;
mod media;
mod network;
mod onion;
mod persist;
mod runner;
mod store;
mod turn;
mod types_ext;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-agent/agent-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use crate::ride::kernel::ride_network_host::Context;

const REQUEST: &str = "request";
const RESPONSE: &str = "response";
const PROVIDER_DELTA: &str = "ride-std::agent::provider-delta";

pub struct AgentComponent;

impl exports::ride::kernel::ride_network_guest::Guest for AgentComponent {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        let request = ctx.get_value(REQUEST).unwrap_or_default();
        match channel.as_str() {
            api::API => {
                let answer = api::handle(&request).await;
                ctx.set_value(RESPONSE, answer.as_slice());
                Ok(())
            }
            api::CORE_AGENT_OPS => {
                match api::handle_agent_ops(&request).await? {
                    Some(answer) => ctx.set_value(RESPONSE, answer.as_slice()),
                    None => ctx.next().await?,
                }
                Ok(())
            }
            persist::HOME_CHANNEL => {
                let answer = persist::agent_home(request).await?;
                ctx.set_value(RESPONSE, answer.as_slice());
                Ok(())
            }
            turn::journal::TOOL_OUTPUT => {
                turn::journal::tool_output(&request).await;
                Ok(())
            }
            PROVIDER_DELTA => {
                ai::provider_delta(&request).await;
                Ok(())
            }
            other => Err(format!("no agent channel `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for AgentComponent {
    async fn init() -> Result<(), String> {
        lifecycle::init().await
    }

    async fn teardown() -> Result<(), String> {
        lifecycle::teardown().await
    }
}

export!(AgentComponent);
