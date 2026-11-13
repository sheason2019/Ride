//! The six daemon-side KOA slices and the built-in tool registry behind them.

use crate::BusError;
use crate::ai::ContentBlock;
use crate::ride::std::context::{
    PromptIngestContext, ProviderRequestContext, ToolCatalogContext, ToolExecuteContext,
    TurnPrepareContext, WorkspaceOpenContext,
};
use crate::workspace::engine::Tool;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::Mutex as AsyncMutex;

struct ActiveAgentTools {
    tools: AsyncMutex<Vec<Box<dyn Tool>>>,
}

static ACTIVE_AGENT_TOOLS: LazyLock<Mutex<HashMap<String, Arc<ActiveAgentTools>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn register_agent_tools(agent_id: &str, tools: Vec<Box<dyn Tool>>) {
    ACTIVE_AGENT_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            agent_id.to_string(),
            Arc::new(ActiveAgentTools {
                tools: AsyncMutex::new(tools),
            }),
        );
}

fn active_tools(agent_id: &str) -> Option<Arc<ActiveAgentTools>> {
    ACTIVE_AGENT_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
}

pub async fn core_workspace_open(
    ctx: WorkspaceOpenContext,
) -> Result<WorkspaceOpenContext, BusError> {
    crate::server::open_workspace(&ctx).await?;
    Ok(ctx)
}

pub async fn core_prompt_ingest(ctx: PromptIngestContext) -> Result<PromptIngestContext, BusError> {
    Ok(ctx)
}

pub async fn core_turn_prepare(ctx: TurnPrepareContext) -> Result<TurnPrepareContext, BusError> {
    Ok(ctx)
}

pub async fn core_provider_request(
    ctx: ProviderRequestContext,
) -> Result<ProviderRequestContext, BusError> {
    Ok(ctx)
}

pub async fn core_tool_catalog(
    mut ctx: ToolCatalogContext,
) -> Result<ToolCatalogContext, BusError> {
    let Some(active) = active_tools(&ctx.agent_id) else {
        return Ok(ctx);
    };
    let tools = active.tools.lock().await;
    ctx.specs = tools
        .iter()
        .map(|tool| {
            let spec = tool.spec();
            crate::ride::std::context::ToolSpec {
                name: spec.name.to_string(),
                description: spec.description.to_string(),
                input_schema_json: serde_json::to_string(&spec.input_schema)
                    .unwrap_or_else(|_| "{}".into()),
            }
        })
        .collect();
    Ok(ctx)
}

pub async fn core_tool_execute(
    mut ctx: ToolExecuteContext,
) -> Result<ToolExecuteContext, BusError> {
    let (content_json, is_error) = tool_execute(&ctx).await;
    ctx.content_json = content_json;
    ctx.is_error = is_error;
    Ok(ctx)
}

async fn tool_execute(ctx: &ToolExecuteContext) -> (String, bool) {
    let Some(active) = active_tools(&ctx.agent_id) else {
        return outcome_error(format!("unknown tool: {}", ctx.tool_name));
    };
    let tools = active.tools.lock().await;
    let Some(tool) = tools
        .iter()
        .find(|tool| tool.spec().name.as_ref() == ctx.tool_name)
    else {
        return outcome_error(format!("unknown tool: {}", ctx.tool_name));
    };
    let input = serde_json::from_str(&ctx.arguments_json).unwrap_or(serde_json::Value::Null);
    match tool.call(&ctx.call_id, input).await {
        Ok(content) => (
            serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
            false,
        ),
        Err(err) => outcome_error(err.to_string()),
    }
}

fn outcome_error(message: String) -> (String, bool) {
    let content = vec![ContentBlock::Text { text: message }];
    (
        serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        true,
    )
}

macro_rules! imported_slice {
    ($fn:ident, $module:ident, $context:ty, $core:ident) => {
        pub async fn $fn(ctx: $context) -> Result<$context, BusError> {
            #[cfg(target_arch = "wasm32")]
            {
                crate::ride::std::$module::handle(ctx).await
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                $core(ctx).await
            }
        }
    };
}

imported_slice!(
    prompt_ingest,
    prompt_ingest,
    PromptIngestContext,
    core_prompt_ingest
);
imported_slice!(
    turn_prepare,
    turn_prepare,
    TurnPrepareContext,
    core_turn_prepare
);
imported_slice!(
    provider_request,
    provider_request,
    ProviderRequestContext,
    core_provider_request
);
imported_slice!(
    tool_catalog,
    tool_catalog,
    ToolCatalogContext,
    core_tool_catalog
);
imported_slice!(
    tool_execute_slice,
    tool_execute,
    ToolExecuteContext,
    core_tool_execute
);
