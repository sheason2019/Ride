//! The `ride-std-agent` microservice: agent entities, durable SQLite conversation
//! storage, direct `#api` / `#events/page` RPC endpoints, on-demand `#agents`
//! and `#events/stream` streams, multi-round turn loop, and history compaction.

mod bus;
mod cancel;
mod compact;
mod compact_policy;
mod entities;
mod foundation;
mod media;
mod model_cache;
mod runner;
mod runtime;
mod schema;
mod storage;

pub(crate) mod contract {
    ride_contract::generate!("module.json");
}

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-agent/agent-guest@0.1.0",
    generate_all,
});

use crate::contract::{
    AgentEvent, ExtToolOutputEvent as ExtToolOutput, ToolOutputDelta, ToolOutputEvent,
};
use crate::ride::kernel::bus::{Delivery, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

const API_CHANNEL: &str = crate::contract::channels::AGENT_SESSION_API;
const TOOL_OUTPUT_CHANNEL: &str = crate::contract::channels::AGENT_EXT_TOOL_OUTPUT;

pub struct AgentComponent;

impl exports::ride::kernel::module_guest::Guest for AgentComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Central {
            return Ok(());
        }
        foundation::set_retiring(false);
        schema::init_identity(ctx.origin());
        entities::init()?;

        let channels: &[&str] = &[
            API_CHANNEL,
            entities::api::MEDIA_WRITE_CHANNEL,
            entities::api::MEDIA_READ_CHANNEL,
            storage::EVENTS_CATCHUP_CHANNEL,
            storage::EVENTS_PAGE_CHANNEL,
            schema::SCHEMA_CHANNEL,
            schema::APPLY_SELF_CHANNEL,
            model_cache::MODELS_LIVE_CHANNEL,
            TOOL_OUTPUT_CHANNEL,
            crate::contract::channels::KERNEL_EXT_LICENSES,
        ];
        let mut subs = Vec::with_capacity(channels.len());
        for &ch in channels {
            subs.push((ch, ctx.subscribe(ch.to_string()).await?));
        }

        model_cache::refresh().await;

        for (ch, mut sub) in subs {
            let concurrent = matches!(
                ch,
                API_CHANNEL
                    | entities::api::MEDIA_WRITE_CHANNEL
                    | entities::api::MEDIA_READ_CHANNEL
                    | storage::EVENTS_CATCHUP_CHANNEL
                    | storage::EVENTS_PAGE_CHANNEL
                    | schema::SCHEMA_CHANNEL
                    | schema::APPLY_SELF_CHANNEL
            );
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if concurrent {
                        spawn_local(async move {
                            finish_route(route(ch, &d).await, &d);
                        });
                    } else {
                        finish_route(route(ch, &d).await, &d);
                    }
                }
            });
        }

        ctx.ready();
        entities::api::spawn_agents_publisher();
        entities::recover_on_boot().await;
        ctx.wait_teardown().await;

        foundation::set_retiring(true);
        runtime::teardown().await;
        storage::teardown().await;
        entities::teardown();
        Ok(())
    }
}

fn finish_route(res: Result<Vec<u8>, String>, d: &Delivery) {
    match res {
        Ok(bytes) => d.reply(&bytes),
        Err(err) => d.fail(&err),
    }
}

async fn route(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        API_CHANNEL => {
            let caller = d.meta().caller;
            let request = d.payload();
            Ok(entities::api::handle_api(&caller, &request).await)
        }
        entities::api::MEDIA_WRITE_CHANNEL => {
            Ok(entities::api::handle_media_write(&d.payload()).await)
        }
        entities::api::MEDIA_READ_CHANNEL => {
            Ok(entities::api::handle_media_read(&d.payload()).await)
        }
        storage::EVENTS_CATCHUP_CHANNEL => storage::stream::handle_catchup(&d.payload()).await,
        storage::EVENTS_PAGE_CHANNEL => storage::stream::handle_page(&d.payload()).await,
        schema::SCHEMA_CHANNEL => schema::handle_schema(&d.payload()).await,
        schema::APPLY_SELF_CHANNEL => schema::handle_apply(d).await,
        model_cache::MODELS_LIVE_CHANNEL => {
            model_cache::apply_changed(&d.payload());
            Ok(Vec::new())
        }
        TOOL_OUTPUT_CHANNEL => {
            let Ok(ev) = serde_json::from_slice::<ExtToolOutput>(&d.payload()) else {
                return Ok(Vec::new());
            };
            let chunk = match ev.delta {
                ToolOutputDelta::Stdout(chunk) | ToolOutputDelta::Stderr(chunk) => chunk,
            };
            let _ = storage::project(&AgentEvent::ToolOutput(ToolOutputEvent {
                agent_id: ev.agent_id,
                call_id: ev.call_id,
                chunk,
            }))
            .await;
            Ok(Vec::new())
        }
        crate::contract::channels::KERNEL_EXT_LICENSES => {
            Ok(include_bytes!(concat!(env!("OUT_DIR"), "/licenses.json")).to_vec())
        }
        other => Err(format!("ride-std-agent does not listen on `{other}`")),
    }
}

export!(AgentComponent);
