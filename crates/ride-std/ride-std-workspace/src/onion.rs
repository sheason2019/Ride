use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_protocol::ext::{MakeInstructionFrame, ToolExecuteFrame};
use crate::ride::std_protocol::ext::{PromptIngestFrame, TurnPrepareFrame};
use crate::workspace::conversation::History;
use ride_std_conversation::wit::ride::std_protocol::types::ContentBlock;
use ride_std_core::channels::{EXT_PROMPT_INGEST, EXT_TURN_PREPARE};
use ride_std_core::frame::emit_optional_slice;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub(crate) async fn prompt_ingest(ctx: PromptIngestFrame) -> Result<PromptIngestFrame, BusError> {
    let chain = Context::new();
    emit_optional_slice(EXT_PROMPT_INGEST, &ctx, &chain).await
}

pub(crate) async fn turn_prepare(ctx: TurnPrepareFrame) -> Result<TurnPrepareFrame, BusError> {
    let chain = Context::new();
    emit_optional_slice(EXT_TURN_PREPARE, &ctx, &chain).await
}

pub(crate) fn outcome_error(message: String) -> (String, bool) {
    let content = vec![ContentBlock::Text(message)];
    (
        serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        true,
    )
}

pub(crate) async fn resolve_tool_images(frame: &mut ToolExecuteFrame) {
    let images = AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&frame.agent_id)
        .cloned();
    if let Some(images) = images {
        let mut content: Vec<ContentBlock> =
            serde_json::from_str(&frame.content_json).unwrap_or_default();
        crate::workspace::conversation::media::normalize_content(
            &mut content,
            Some(&images.resolve),
            images.place.as_ref(),
        )
        .await;
        frame.content_json = serde_json::to_string(&content).unwrap_or_else(|_| "[]".into());
    }
}

pub(crate) async fn build_instructions(mut frame: MakeInstructionFrame) -> MakeInstructionFrame {
    let contributed = crate::ext_host::instruction_sections(&frame.agent_id, frame.subagent).await;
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
    frame
}

pub(crate) async fn ingest_prompt(
    agent_id: &str,
    entry_id: String,
    content: Vec<ContentBlock>,
    extra: ride_std_conversation::types_ext::Extra,
) -> Result<Option<(Vec<ContentBlock>, ride_std_conversation::types_ext::Extra)>, BusError> {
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
    use crate::ride::std_protocol::ext::ToolOutputEvent;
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
            ride_std_conversation::wit::ride::std_protocol::types::ToolOutputDelta::Stdout(
                chunk,
            )
            | ride_std_conversation::wit::ride::std_protocol::types::ToolOutputDelta::Stderr(
                chunk,
            ) => chunk,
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
