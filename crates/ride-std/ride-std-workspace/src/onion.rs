//! The six daemon-side KOA slices and the built-in tool registry behind them.

use crate::BusError;
use crate::ride::std::context::{
    PromptIngestContext, ToolCatalogContext, ToolExecuteContext, TurnPrepareContext,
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

/// A core tool schema as the WIT record the catalog chain carries. Both
/// directions of the display metadata live here so no caller guesses a verb.
fn wit_spec(spec: &ride_std_core::types::ToolSpec) -> crate::ride::std::context::ToolSpec {
    use crate::ride::std::context::{ToolDisplayMeta, ToolDisplayStyle};
    use ride_std_core::types::ToolDisplayStyle as CoreStyle;
    crate::ride::std::context::ToolSpec {
        name: spec.name.to_string(),
        description: spec.description.to_string(),
        input_schema_json: serde_json::to_string(&spec.input_schema)
            .unwrap_or_else(|_| "{}".into()),
        display: spec.display.as_ref().map(|meta| ToolDisplayMeta {
            verb: meta.verb.clone(),
            style: match meta.style {
                CoreStyle::Code => ToolDisplayStyle::Code,
                CoreStyle::Prose => ToolDisplayStyle::Prose,
                CoreStyle::Path => ToolDisplayStyle::Path,
            },
            tail_preview: meta.tail_preview,
            summary_key: meta.summary_key.clone(),
            location_key: meta.location_key.clone(),
        }),
    }
}

fn core_spec(spec: &crate::ride::std::context::ToolSpec) -> ride_std_core::types::ToolSpec {
    use crate::ride::std::context::ToolDisplayStyle as WitStyle;
    use ride_std_core::types::{ToolDisplayMeta, ToolDisplayStyle};
    ride_std_core::types::ToolSpec {
        name: spec.name.clone().into(),
        description: spec.description.clone().into(),
        input_schema: serde_json::from_str(&spec.input_schema_json)
            .unwrap_or(schemars::schema::Schema::Bool(true)),
        display: spec.display.as_ref().map(|meta| ToolDisplayMeta {
            verb: meta.verb.clone(),
            style: match meta.style {
                WitStyle::Code => ToolDisplayStyle::Code,
                WitStyle::Prose => ToolDisplayStyle::Prose,
                WitStyle::Path => ToolDisplayStyle::Path,
            },
            tail_preview: meta.tail_preview,
            summary_key: meta.summary_key.clone(),
            location_key: meta.location_key.clone(),
        }),
    }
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
    ctx.specs
        .extend(tools.iter().map(|tool| wit_spec(&tool.spec())));
    drop(tools);
    // Every optional bundle gets to add or refine a tool before the catalog
    // leaves this listener. The seed is the tools just collected, so an
    // extension enriches the catalog rather than replacing it.
    let extended = crate::ext_host::extend_catalog(ctx.specs.iter().map(core_spec).collect()).await;
    ctx.specs = extended.iter().map(wit_spec).collect();
    Ok(ctx)
}

pub async fn core_tool_execute(
    mut ctx: ToolExecuteContext,
) -> Result<ToolExecuteContext, BusError> {
    // Extensions see the call before this instance's own tools do. One that
    // handles it writes `handled`, and the chain tail must not then run a tool
    // it does not own just to overwrite the extension's result.
    let frame = ride_std_core::channel::ToolExecuteFrame {
        state: ctx.state.clone(),
        agent_id: ctx.agent_id.clone(),
        call_id: ctx.call_id.clone(),
        tool_name: ctx.tool_name.clone(),
        arguments_json: ctx.arguments_json.clone(),
        content_json: ctx.content_json.clone(),
        is_error: ctx.is_error,
        vision: ctx.vision,
        subagent: ctx.subagent,
        output_sink: ctx.output_sink.clone(),
        handled: false,
        display: None,
    };
    let extended = crate::ext_host::extend_tool_execute(&frame).await?;
    let (content_json, is_error) = if extended.handled {
        (extended.content_json, extended.is_error)
    } else {
        tool_execute(&ctx).await
    };
    ctx.handled = extended.handled;
    // A tool may answer with an image. Resolve it — or replace it with the
    // note a model that cannot see reads — here, where the files and the
    // model's vision are known, before the content joins the conversation.
    let images = AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&ctx.agent_id)
        .cloned();
    if let Some(images) = images {
        let mut content: Vec<ContentBlock> =
            serde_json::from_str(&content_json).unwrap_or_default();
        crate::workspace::conversation::media::normalize_content(
            &mut content,
            Some(&images.resolve),
            images.place.as_ref(),
        )
        .await;
        ctx.content_json = serde_json::to_string(&content).unwrap_or_else(|_| "[]".into());
    } else {
        ctx.content_json = content_json;
    }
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

/// The one inbound path for a prompt entering an agent, from the daemon's
/// WebSocket, an external source, or a sub-agent. Everything that takes a
/// turn in goes through this single function so the `content`/`extra` JSON is
/// deserialized in one place: the machine module on the chain normalises the
/// metadata (source, time), and the caller writes what comes back onto the
/// record. `None` means an onion policy refused the turn.
pub(crate) async fn ingest_prompt(
    agent_id: &str,
    entry_id: String,
    content: Vec<ContentBlock>,
    extra: ride_std_core::types::Extra,
) -> Result<Option<(Vec<ContentBlock>, ride_std_core::types::Extra)>, BusError> {
    let ingest = prompt_ingest(PromptIngestContext {
        state: Vec::new(),
        agent_id: agent_id.to_string(),
        entry_id,
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        extra_json: serde_json::to_string(&extra).unwrap_or_else(|_| "{}".into()),
        accepted: true,
    })
    .await?;
    if !ingest.accepted {
        return Ok(None);
    }
    let content = serde_json::from_str(&ingest.content_json).unwrap_or(content);
    let extra = serde_json::from_str(&ingest.extra_json).unwrap_or(extra);
    Ok(Some((content, extra)))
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

/// Append the workspace's paragraphs to the instruction chain. `SYSTEM`,
/// `AUDIT` and the media capability belong here; the machine owns its own
/// dispatch paragraphs and appends them further down the onion.
pub(crate) async fn instruction_listener(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    use ride_std_core::channel::MakeInstructionFrame;
    let (agent_id, subagent) = payload::<MakeInstructionFrame>(ctx)
        .map(|frame| (frame.agent_id, frame.subagent))
        .unwrap_or_default();
    // Gather extension sections before the unwind: the closure that applies
    // the workspace's own paragraphs cannot await the optional chain.
    let contributed = crate::ext_host::instruction_sections(&agent_id, subagent).await;
    ride_std_core::frame::unwind_chain(ctx, |frame: &mut MakeInstructionFrame| {
        frame
            .instructions
            .push(crate::workspace::conversation::prompts::SYSTEM.to_string());
        frame
            .instructions
            .push(crate::workspace::conversation::prompts::AUDIT.to_string());
        frame
            .instructions
            .push(crate::workspace::conversation::prompts::WORKSPACE_MEDIA.to_string());
        for section in contributed {
            frame.instructions.push(section.content);
        }
    })
    .await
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

/// The history a controlled extension API will read or write, when this
/// instance serves that agent.
pub(crate) fn agent_history(agent_id: &str) -> Option<History> {
    AGENT_HISTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
}

/// The listener behind `ride-std::workspace::tool-output`: one streamed
/// increment of a dispatched call, folded into its conversation's document
/// while the call still runs.
pub(crate) async fn tool_output(frame: &[u8]) {
    use ride_std_core::channel::ToolOutputEvent;
    let Ok(event) = serde_json::from_slice::<ToolOutputEvent>(frame) else {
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

use crate::workspace::conversation::RuntimeHost;

/// What a conversation's runtime hands the frame handlers: the host that
/// keeps the store and fans the events out, and the configure that resolves
/// what a turn runs with.
#[derive(Clone)]
pub(crate) struct AgentHost {
    pub(crate) host: RuntimeHost,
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

/// Whether this instance built tools for the agent: the workspace half of
/// the tool onion, read the same way.
pub(crate) fn serves_agent_tools(agent_id: &str) -> bool {
    ACTIVE_AGENT_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(agent_id)
}

/// The host for a streamed event whose run belongs to this instance, if any.
pub(crate) fn agent_host_for(agent_id: &str) -> Option<AgentHost> {
    AGENT_HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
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

pub(crate) fn agent_images(agent_id: &str) -> Option<AgentImages> {
    AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
}
