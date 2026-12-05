//! The agent module: the turn loop, the conversation documents, the agent rows
//! and their media — everything one ride keeps per agent, on the daemon's side.
//!
//! * the **agent entity** — `agents/<id>/agent.json`, its media, and its live
//!   state — served directly to clients over `agent-rpc` / `agents`, and to
//!   internal modules over `ride-std::agent::api` and `ride-std::core::agent-ops`;
//! * the **turn** — the queue, the loop, the fold, and the recovery breaker
//!   over one Loro document per agent stored by `ride-std-persist`;
//! * the **channels** other modules speak: `make-instruction` to instructions,
//!   `tool-execute` / `tool-catalog` / `compaction-facts` to extensions,
//!   `provider-delta` from provider, and `agent-home` from persist.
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
mod engine;
mod history;
mod lifecycle;
mod media;
mod network;
mod persist;
mod record;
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
        let peer = || {
            ctx.get_value("peer")
                .and_then(|value| String::from_utf8(value).ok())
                .unwrap_or_default()
        };
        let text = || String::from_utf8(request.clone()).unwrap_or_default();
        match channel.as_str() {
            api::API => {
                let answer = api::handle(&request).await;
                ctx.set_value(RESPONSE, answer.as_slice());
                Ok(())
            }
            api::AGENT_RPC => {
                let peer = peer();
                let body = text();
                drop(wit_bindgen::rt::async_support::spawn_local(async move {
                    api::handle_rpc(peer, body).await;
                }));
                Ok(())
            }
            api::AGENTS_STREAM => {
                api::subscribe_agents(peer()).await;
                Ok(())
            }
            api::LINK_GONE => {
                api::handle_link_gone(&peer());
                Ok(())
            }
            api::LINK_ERROR => {
                eprintln!("warning: link {} refused a write: {}", peer(), text());
                Ok(())
            }
            api::CORE_AGENT_OPS => {
                let answer = api::handle_agent_ops(&request).await?;
                ctx.set_value(RESPONSE, answer.as_slice());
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
