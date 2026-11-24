//! The six daemon-side KOA slices, spoken in the shared serde DTOs.
//!
//! These frames used to be WIT records in `context.wit` with JSON shuttled
//! between the two spellings. The core types are the only contract now, so a
//! listener, an interceptor and an optional bundle all read the same fields.

use crate::BusError;
use crate::workspace::conversation::History;
use ride_std_core::channel::ToolExecuteFrame;
use ride_std_core::types::{ContentBlock, PromptIngestFrame, ToolCatalogFrame, TurnPrepareFrame};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub async fn core_prompt_ingest(ctx: PromptIngestFrame) -> Result<PromptIngestFrame, BusError> {
    Ok(ctx)
}

pub async fn core_turn_prepare(ctx: TurnPrepareFrame) -> Result<TurnPrepareFrame, BusError> {
    Ok(ctx)
}

pub async fn core_tool_catalog(ctx: ToolCatalogFrame) -> Result<ToolCatalogFrame, BusError> {
    // The core offers no tools of its own: every spec on this chain was either
    // written by a listener ahead of us or is added by an optional bundle.
    // What reaches the caller is one catalog, not two passed out of band.
    Ok(crate::ext_host::extend_catalog(&ctx).await)
}

pub async fn core_tool_execute(mut ctx: ToolExecuteFrame) -> Result<ToolExecuteFrame, BusError> {
    // Extensions own every tool. One that handles the call writes `handled`;
    // the core has no tool of its own to fall back to.
    let extended = crate::ext_host::extend_tool_execute(&ctx).await?;
    let (content_json, is_error) = if extended.handled {
        (extended.content_json, extended.is_error)
    } else {
        outcome_error(format!("unknown tool: {}", ctx.tool_name))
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
    let ingest = prompt_ingest(PromptIngestFrame {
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
    ($fn:ident, $channel:expr, $context:ty) => {
        pub async fn $fn(ctx: $context) -> Result<$context, BusError> {
            crate::channel_dispatch::emit_slice($channel, ctx).await
        }
    };
}

imported_slice!(
    prompt_ingest,
    ride_std_core::channels::CORE_PROMPT_INGEST,
    PromptIngestFrame
);
imported_slice!(
    turn_prepare,
    ride_std_core::channels::CORE_TURN_PREPARE,
    TurnPrepareFrame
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
    let Some(mut request) = payload::<ToolCatalogFrame>(ctx) else {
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

// ---- The turn loop's host side ----
//
// The loop now lives in this crate; the history, its events and the documents
// are all local. What remains in these registries is the small part a turn
// needs during its life: the host that owns the document, and the images an
// extension's tool result may carry. Both are filled when the conversation's
// runtime opens and dropped when it stops.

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

/// Registers the host of a conversation whose turn loop is running here: the
/// driver fetches it once when it starts a run.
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
