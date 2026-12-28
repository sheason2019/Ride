//! Foundry: zero-dispatch JavaScript module authoring extension powered by
//! the bundled `ride_js_runtime.wasm` QuickJS WASIp3 component.

mod templates;
mod tools;
mod workspace;

use crate::ride::kernel::bus::{Delivery, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

pub(crate) mod contract {
    ride_contract::generate!("module.json");
}

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-foundry/foundry-guest@0.1.0",
    generate_all,
});

pub struct FoundryComponent;

impl exports::ride::kernel::module_guest::Guest for FoundryComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Central {
            return Ok(());
        }
        let channels = [
            crate::contract::channels::AGENT_EXT_INSTRUCTION,
            crate::contract::channels::AGENT_EXT_TOOL_CATALOG,
            crate::contract::channels::AGENT_EXT_TOOL_EXECUTE_SELF,
            crate::contract::channels::KERNEL_EXT_LICENSES,
        ];
        let mut tasks = Vec::with_capacity(channels.len());
        for ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            tasks.push(spawn_local(async move {
                while let Some(d) = sub.next().await {
                    spawn_local(async move {
                        match handle_channel(ch, &d).await {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    });
                }
            }));
        }
        ctx.ready();
        ctx.wait_teardown().await;
        drop(tasks);
        Ok(())
    }
}

async fn handle_channel(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        crate::contract::channels::AGENT_EXT_INSTRUCTION => {
            let allow = if d.payload().is_empty() {
                true
            } else {
                let req: crate::contract::InstructionRequest =
                    serde_json::from_slice(&d.payload()).map_err(|e| e.to_string())?;
                matches!(req.group.as_deref(), None | Some("subagent"))
            };
            let sections = if allow {
                tools::instruction_sections()
            } else {
                Vec::new()
            };
            let resp = crate::contract::InstructionResponse { sections };
            serde_json::to_vec(&resp).map_err(|e| e.to_string())
        }
        crate::contract::channels::AGENT_EXT_TOOL_CATALOG => {
            let req: crate::contract::ToolCatalogRequest =
                serde_json::from_slice(&d.payload()).map_err(|e| e.to_string())?;
            let specs = if matches!(req.group.as_deref(), None | Some("subagent")) {
                tools::specs()
            } else {
                Vec::new()
            };
            let resp = crate::contract::ToolCatalogResponse { specs };
            serde_json::to_vec(&resp).map_err(|e| e.to_string())
        }
        crate::contract::channels::AGENT_EXT_TOOL_EXECUTE_SELF => {
            let req: crate::contract::ToolExecuteRequest =
                serde_json::from_slice(&d.payload()).map_err(|e| e.to_string())?;
            let resp = tools::execute(&req).await;
            serde_json::to_vec(&resp).map_err(|e| e.to_string())
        }
        crate::contract::channels::KERNEL_EXT_LICENSES => {
            Ok(include_bytes!(concat!(env!("OUT_DIR"), "/licenses.json")).to_vec())
        }
        other => Err(format!("unhandled foundry channel `{other}`")),
    }
}

export!(FoundryComponent);
