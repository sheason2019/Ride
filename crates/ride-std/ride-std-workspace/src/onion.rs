use crate::ride::std_protocol::agent::AgentEventFrame;
use crate::ride::std_protocol::ext::{MakeInstructionFrame, ToolExecuteFrame};
use crate::ride::std_protocol::ext::{PromptIngestFrame, TurnPrepareFrame};
use crate::workspace::conversation::journal::FoldItem;
use ride_std_conversation::wit::ride::std_protocol::types::ContentBlock;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::mpsc;

pub(crate) async fn prompt_ingest(ctx: PromptIngestFrame) -> Result<PromptIngestFrame, String> {
    crate::ext_host::emit_optional("ride-std::ext::prompt-ingest", &ctx).await
}

pub(crate) async fn turn_prepare(ctx: TurnPrepareFrame) -> Result<TurnPrepareFrame, String> {
    crate::ext_host::emit_optional("ride-std::ext::turn-prepare", &ctx).await
}

/// The last listener on `ride-std::ext::tool-execute`: every bundle has had
/// its turn by the time this runs, so the chain holds either the answered
/// result or the untouched request frame. A call nobody owned is either one
/// of the workspace's own tools — `sub_agent`, `sub_agents`, `audit`, `report`
/// — which run here, or an `unknown tool: <name>` error. A bundle that owns a
/// tool short-circuits the chain before this runs, which is why the image work
/// belongs to the caller, not here.
pub(crate) async fn tool_execute(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .unwrap_or_default();
    let mut outcome: ToolExecuteFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    if !outcome.handled {
        if crate::workspace::tools::owns(&outcome.tool_name) {
            crate::workspace::tools::execute(&mut outcome).await?;
        } else {
            let (content_json, is_error) =
                outcome_error(format!("unknown tool: {}", outcome.tool_name));
            outcome.content_json = content_json;
            outcome.is_error = is_error;
        }
    }
    let bytes = serde_json::to_vec(&outcome).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

/// How the tool chain's last listener answers a call no extension or workspace
/// tool owned: one text block carrying `unknown tool: <name>`, marked as an
/// error.
pub(crate) fn outcome_error(message: String) -> (String, bool) {
    let content = vec![ContentBlock::Text(message)];
    (
        serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        true,
    )
}

/// The caller's step on every tool result, whichever listener answered it:
/// resolve or replace the images with the resolver and placer this
/// conversation was built with, so a model that cannot see gets a note and a
/// seeing model gets bytes. This cannot live in the chain's last listener,
/// because a bundle that owns a tool answers without calling `next`.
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

/// Walks the prompt-ingest chain once for a message: extensions that know
/// where it came from may enrich its content and metadata before the
/// workspace supplies its own fallbacks. The chain is optional — with no
/// extension mounted, the caller's values stand unchanged. `None` means an
/// extension refused the message, and it is not taken in.
pub(crate) async fn ingest_prompt(
    agent_id: &str,
    entry_id: String,
    content: Vec<ContentBlock>,
    extra: ride_std_conversation::types_ext::Extra,
) -> Result<Option<(Vec<ContentBlock>, ride_std_conversation::types_ext::Extra)>, String> {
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

/// The fold queues of the runs this instance is driving: the machine module's
/// streamed output joins the run's own events, so it lands in the document in
/// the order they were queued.
static AGENT_FOLDS: LazyLock<Mutex<HashMap<String, mpsc::UnboundedSender<FoldItem>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register the fold of a run while it lives. The driver drops it before the
/// run settles, so a late increment cannot land after the outcome.
pub(crate) fn register_fold(agent_id: &str, sender: mpsc::UnboundedSender<FoldItem>) {
    AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(agent_id.to_string(), sender);
}

pub(crate) fn drop_fold(agent_id: &str) {
    AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
}

/// The runs this instance drives, by run id. An event names its run, not its
/// conversation, so the fold that takes it is found through the agent id.
static AGENT_RUNS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn track_run(run_id: &str, agent_id: &str) {
    AGENT_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(run_id.to_string(), agent_id.to_string());
}

pub(crate) fn untrack_run(run_id: &str) {
    AGENT_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(run_id);
}

fn agent_of(run_id: &str) -> Option<String> {
    AGENT_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(run_id)
        .cloned()
}

/// The listener behind `ride-std::workspace::agent-event`: one step of a run
/// the loop reported on the sink it was handed. Routed by run id to the fold
/// of the agent driving it; no response, because it is a callback.
pub(crate) async fn agent_event(frame: &[u8]) {
    let Ok(event) = serde_json::from_slice::<AgentEventFrame>(frame) else {
        return;
    };
    let Some(agent_id) = agent_of(&event.run_id) else {
        return;
    };
    let fold = AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&agent_id)
        .cloned();
    if let Some(fold) = fold {
        let _ = fold.send(FoldItem::Event(event.event));
    }
}

/// The image work the loop asks for on `ride-std::core::tool-result`: a tool
/// result that carries an image is resolved where the files are, and the
/// answered frame goes back to the loop as this channel's response.
pub(crate) async fn tool_result(frame: &[u8]) -> Result<Vec<u8>, String> {
    let mut outcome: ToolExecuteFrame =
        serde_json::from_slice(frame).map_err(|err| err.to_string())?;
    resolve_tool_images(&mut outcome).await;
    serde_json::to_vec(&outcome).map_err(|err| err.to_string())
}

/// The listener behind `ride-std::workspace::tool-output`: one streamed
/// increment of a dispatched call, queued for the fold to write after the
/// events the run queued before it. Nothing is written here.
pub(crate) async fn tool_output(frame: &[u8]) {
    use crate::ride::std_protocol::ext::ToolOutputEvent;
    let Ok(event) = serde_json::from_slice::<ToolOutputEvent>(frame) else {
        return;
    };
    let fold = AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&event.agent_id)
        .cloned();
    if let Some(fold) = fold {
        let chunk = match &event.delta {
            ride_std_conversation::wit::ride::std_protocol::types::ToolOutputDelta::Stdout(
                chunk,
            )
            | ride_std_conversation::wit::ride::std_protocol::types::ToolOutputDelta::Stderr(
                chunk,
            ) => chunk,
        };
        let _ = fold.send(FoldItem::ToolOutput {
            call_id: event.call_id,
            chunk: chunk.clone(),
        });
    }
}

// ---- The turn loop's host side ----
//
// The loop lives in its own wasm; the history, its events and the documents
// stay here. What remains in these registries is the small part a turn needs
// during its life: the host that owns the document, the images an extension's
// tool result may carry, and the run-to-agent route an event arrives on. They
// are filled when the conversation's runtime opens and dropped when it stops.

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
