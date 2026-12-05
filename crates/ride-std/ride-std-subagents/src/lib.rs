//! Pluggable multi-agent orchestration module (`sub_agent`, `sub_agents`,
//! `report`, `audit`).

mod api;
mod tools;

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_agent::api::TaskFinishEvent;
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-subagents/subagents-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct SubagentsComponent;

impl exports::ride::kernel::ride_network_guest::Guest for SubagentsComponent {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => tool_catalog(ctx).await,
            "ride-std::ext::tool-execute" => tool_execute(ctx).await,
            api::SUB_AGENT_FINISH => {
                let frame = ctx.get_value("request").unwrap_or_default();
                watch_finish(&frame).await;
                Ok(())
            }
            other => Err(format!("ride-std-subagents does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for SubagentsComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(SubagentsComponent);

async fn tool_catalog(ctx: &Context) -> Result<(), String> {
    let request: ToolCatalogRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    ctx.next().await?;
    let mut response: ToolCatalogResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => ToolCatalogResponse { specs: Vec::new() },
    };
    for spec in tools::specs(request.subagent) {
        if !response.specs.iter().any(|held| held.name == spec.name) {
            response.specs.push(spec);
        }
    }
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn tool_execute(ctx: &Context) -> Result<(), String> {
    let request: ToolExecuteRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    if !tools::owns(&request.tool_name) {
        return ctx.next().await;
    }
    let response: ToolExecuteResponse = tools::execute(&request).await?;
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn watch_finish(frame: &[u8]) {
    let Ok(finish) = serde_json::from_slice::<TaskFinishEvent>(frame) else {
        return;
    };
    let Ok(view) = api::view(&finish.agent_id).await else {
        return;
    };
    let Some(parent) = view.meta.parent_id.as_deref() else {
        return;
    };
    let line = tools::ended_line(&finish, &view.meta.name);
    let mut extra = serde_json::Map::new();
    extra.insert(
        "source".into(),
        serde_json::Value::String(format!("agent:{}", view.meta.name)),
    );
    extra.insert("kind".into(), serde_json::Value::String("report".into()));
    let _ = api::post(parent, vec![ContentBlock::Text(line)], extra, true, None).await;
}
