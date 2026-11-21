//! The six daemon-side KOA slices and the built-in tool registry behind them.

use crate::BusError;
use crate::ride::std::context::{
    PromptIngestContext, ToolCatalogContext, ToolExecuteContext, TurnPrepareContext,
    WorkspaceOpenContext,
};
use crate::workspace::conversation::History;
use crate::workspace::engine::Tool;
use ride_std_core::types::ContentBlock;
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

pub async fn core_tool_catalog(
    mut ctx: ToolCatalogContext,
) -> Result<ToolCatalogContext, BusError> {
    let Some(active) = active_tools(&ctx.agent_id) else {
        return Ok(ctx);
    };
    let tools = active.tools.lock().await;
    // Appended, not assigned: this listener is the first on the chain, and a
    // listener ahead of it — an intercept plugin, a test's own — may already
    // have written specs into the context. Overwriting would delete them, and
    // the deletion would be indistinguishable from a tool that never existed.
    ctx.specs.extend(tools.iter().map(|tool| {
        let spec = tool.spec();
        crate::ride::std::context::ToolSpec {
            name: spec.name.to_string(),
            description: spec.description.to_string(),
            input_schema_json: serde_json::to_string(&spec.input_schema)
                .unwrap_or_else(|_| "{}".into()),
        }
    }));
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

/// One slice this crate both asks and answers, over the bus rather than in
/// process.
///
/// The difference is the whole of what a middleware can see: a call made
/// in-process never opens a chain, so nothing mounted between this crate and
/// itself — an interceptor that patches the turn's model or the prompt it
/// carries — ever runs. Going out through `emit` and coming back in through
/// this crate's own listener is the same work, one chain later, and now the
/// patch lands before the call does.
macro_rules! imported_slice {
    ($fn:ident, $channel:literal, $context:ty) => {
        pub async fn $fn(ctx: $context) -> Result<$context, BusError> {
            crate::channel_dispatch::emit_slice($channel, ctx).await
        }
    };
}

imported_slice!(
    prompt_ingest,
    "ride-std::core::prompt-ingest",
    PromptIngestContext
);
imported_slice!(
    turn_prepare,
    "ride-std::core::turn-prepare",
    TurnPrepareContext
);

/// The tool catalog, as one chain rather than two calls.
///
/// This crate is a listener on `ride-std::core::tool-catalog`, so the onion
/// runs every ring in one pass: the frame arrives, this listener writes the
/// specs of the tools it owns, `next` hands the same chain to the machine
/// module, which appends the dispatch tools and the listing of machines, and
/// the answer is read back off `response`. The interceptors between the two
/// see a catalog that already has both halves — with an out-of-band second
/// emit they saw two partial ones.
pub(crate) async fn catalog_listener(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    let Some(mut request) = payload::<ToolCatalogContext>(ctx) else {
        return Ok(());
    };
    request = core_tool_catalog(request)
        .await
        .map_err(|err| err.message)?;
    write_payload(ctx, &request)?;
    ctx.next().await?;
    Ok(())
}

/// The frame a listener was handed, as its own type.
fn payload<C: serde::de::DeserializeOwned>(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Option<C> {
    serde_json::from_slice(&ctx.get_value("frame")?).ok()
}

/// Replace the chain's frame with what this listener has so far: the next one
/// reads it, and so does whoever reads the answer.
fn write_payload<C: serde::Serialize>(
    ctx: &crate::ride::kernel::ride_network_host::Context,
    value: &C,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|err| err.to_string())?;
    ctx.set_value("frame", bytes.as_slice());
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

/// The histories of the agents this instance serves: the machine module's
/// streamed output lands here, one draft per call id.
static AGENT_HISTORIES: LazyLock<Mutex<HashMap<String, History>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register_agent_history(agent_id: &str, history: History) {
    AGENT_HISTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(agent_id.to_string(), history);
}

/// The listener behind `ride-std::workspace::tool-output`: one streamed
/// increment of a dispatched call, folded into its conversation's document
/// while the call still runs.
pub(crate) async fn tool_output(frame: &[u8]) {
    use ride_std_core::channel::{Envelope, ToolOutputEvent};
    let Ok(envelope) = Envelope::decode(frame) else {
        return;
    };
    let Ok(event) = envelope.into_result::<ToolOutputEvent>() else {
        return;
    };
    let history = AGENT_HISTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&event.agent_id)
        .cloned();
    if let Some(history) = history {
        let chunk = match &event.delta {
            ride_std_core::types::ToolOutputDelta::Stdout(chunk)
            | ride_std_core::types::ToolOutputDelta::Stderr(chunk) => chunk,
        };
        let _ = history.draft_output(&event.call_id, chunk);
    }
}

// ---- The agent module's host side: the frames a run's loop sends ----
//
// The loop lives in the agent module (`ride_std_agent.wasm`); the history,
// its events, and the workspace documents stay here. What crosses is JSON
// over the bus, one frame per touch, and what a frame needs of the
// workspace — the store, the conversation document, the turn's
// configuration, the images — is looked up in the registries below, filled
// when the conversation's runtime opens and dropped when it stops.

use crate::workspace::conversation::{Configure, RuntimeHost};

/// What a conversation's runtime hands the frame handlers: the host that
/// keeps the store and fans the events out, and the configure that resolves
/// what a turn runs with.
#[derive(Clone)]
pub(crate) struct AgentHost {
    pub(crate) host: RuntimeHost,
    pub(crate) configure: Configure,
}

static AGENT_HOSTS: LazyLock<Mutex<HashMap<String, AgentHost>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registers the host of a conversation whose loop is about to start in the
/// agent module: every frame the loop sends lands here.
pub(crate) fn register_agent_host(agent_id: &str, host: AgentHost) {
    AGENT_HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(agent_id.to_string(), host);
}

pub(crate) fn drop_agent_host(agent_id: &str) {
    AGENT_HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
}

/// Whether this instance is the conversation's host: what the dispatcher
/// reads to answer a frame or pass it down the chain — a frame for a
/// conversation this instance has not opened belongs to whoever opened it,
/// which during a swap is the instance still draining.
pub(crate) fn serves_agent(agent_id: &str) -> bool {
    AGENT_HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(agent_id)
}

/// Whether this instance built tools for the agent: the workspace half of
/// the tool onion, read the same way.
pub(crate) fn serves_agent_tools(agent_id: &str) -> bool {
    ACTIVE_AGENT_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(agent_id)
}

fn agent_host(agent_id: &str) -> Result<AgentHost, BusError> {
    AGENT_HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
        .ok_or_else(|| BusError::not_found(format!("no conversation is running for `{agent_id}`")))
}

/// The image work a request may need, done where the files are: the
/// resolver and the placer a conversation's model was built with.
#[derive(Clone)]
pub(crate) struct AgentImages {
    pub(crate) resolve: crate::workspace::engine::ResolveImage,
    pub(crate) place: Option<crate::workspace::engine::PlaceImage>,
}

static AGENT_IMAGES: LazyLock<Mutex<HashMap<String, AgentImages>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register_agent_images(agent_id: &str, images: AgentImages) {
    AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(agent_id.to_string(), images);
}

pub(crate) fn drop_agent_images(agent_id: &str) {
    AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
}

/// The listener behind `ride-std::agent::history`: one change to the
/// history, kept in the store, fanned out to the workspace's watchers. What
/// the store refuses is what the run hears of.
pub(crate) async fn agent_history(
    notice: ride_std_core::channel::AgentHistoryNotice,
) -> Result<ride_std_core::channel::AgentAck, BusError> {
    use ride_std_core::channel::AgentAck;
    let host = agent_host(&notice.agent_id)?;
    host.host
        .apply_change(notice.change.as_change())
        .await
        .map_err(BusError::internal)?;
    Ok(AgentAck {})
}

/// The listener behind `ride-std::agent::event`: one live event of the run,
/// fanned out. Nothing answers; the event has landed when the handler ends.
pub(crate) async fn agent_event(
    notice: ride_std_core::channel::AgentEventNotice,
) -> Result<ride_std_core::channel::AgentAck, BusError> {
    use ride_std_core::channel::AgentAck;
    let host = agent_host(&notice.agent_id)?;
    host.host.apply_event(&notice.event);
    Ok(AgentAck {})
}

/// The listener behind `ride-std::agent::config`: what the turn runs with,
/// resolved here where the model, the tools, and the settings are.
pub(crate) async fn agent_config(
    request: ride_std_core::channel::AgentConfigRequest,
) -> Result<ride_std_core::channel::AgentConfigData, BusError> {
    let host = agent_host(&request.agent_id)?;
    // The resolution reads the guest-local slices (`turn-prepare`, the
    // catalog), which call back into this dispatcher: the work runs in its
    // own boxed future, so the handler's stack does not fold in on itself.
    let configure = host.configure;
    Box::pin(async move {
        configure
            .config_data()
            .await
            .map_err(|err| BusError::internal(err.to_string()))
    })
    .await
}

/// The listener behind `ride-std::agent::image-resolve`: what the URL
/// names, read where the files are.
pub(crate) async fn agent_image_resolve(
    request: ride_std_core::channel::AgentImageResolveRequest,
) -> Result<ride_std_core::channel::AgentImageResolved, BusError> {
    use ride_std_core::channel::AgentImageResolved;
    let images = AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&request.agent_id)
        .cloned()
        .ok_or_else(|| {
            BusError::not_found(format!(
                "no conversation is running for `{}`",
                request.agent_id
            ))
        })?;
    let read = (images.resolve)(request.url).await;
    Ok(AgentImageResolved { source: read })
}

/// The listener behind `ride-std::agent::image-place`: where the image is
/// kept, for a model that cannot see it. A model that sees none is placed
/// for; one that sees is resolved, and this answers none.
pub(crate) async fn agent_image_place(
    request: ride_std_core::channel::AgentImagePlaceRequest,
) -> Result<ride_std_core::channel::AgentImagePlaced, BusError> {
    use ride_std_core::channel::AgentImagePlaced;
    let images = AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&request.agent_id)
        .cloned()
        .ok_or_else(|| {
            BusError::not_found(format!(
                "no conversation is running for `{}`",
                request.agent_id
            ))
        })?;
    let placed = match images.place {
        Some(place) => (place)(request.url).await,
        None => None,
    };
    Ok(AgentImagePlaced { path: placed })
}
