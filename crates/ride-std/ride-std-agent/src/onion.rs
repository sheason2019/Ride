//! The onion this module sits in: the hooks it emits to optional bundles, the
//! tool chain it walks for every call its loop makes, and the registries a run
//! needs while it lives.
//!
//! What the workspace used to do on the loop's behalf — resolving a tool
//! result's images where the media is, folding a call's streamed output into
//! the conversation, fanning a run's steps into a document — is here now,
//! because the media, the streams and the documents are here.

use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, PromptIngestRequest, PromptIngestResponse,
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteResponse,
};
use crate::turn::journal::FoldItem;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::mpsc;

/// The hook a message walks before it is taken in: an extension that knows
/// where it came from may enrich its content and metadata.
const PROMPT_INGEST: &str = "ride-std::ext::prompt-ingest";
/// The chain every tool call walks.
pub(crate) const TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";
/// The hook that adds a bundle's own tools to a turn's catalog.
const TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
/// The hook that adds a bundle's own facts to a compaction summary.
const COMPACTION_FACTS: &str = "ride-std::ext::compaction-facts";
/// A dispatched call's streamed output, folded into the record it answers.
pub(crate) const TOOL_OUTPUT: &str = "ride-std::workspace::tool-output";

/// The catalog every extension has added its tools to. The turn's context
/// travels with the request so a bundle can decide which of its tools belong to
/// a subagent, a seeing model, or a machine-bound turn.
pub(crate) async fn extend_catalog(
    request: &ToolCatalogRequest,
) -> Vec<crate::ride::std_provider::types::ToolSpec> {
    match crate::network::optional::<ToolCatalogRequest, ToolCatalogResponse>(TOOL_CATALOG, request)
        .await
    {
        Ok(Some(response)) => response.specs,
        _ => Vec::new(),
    }
}

/// Extra facts a compaction should carry forward, from every extension that
/// keeps state outside the conversation's history.
pub(crate) async fn compaction_facts(request: &CompactionFactsRequest) -> Vec<String> {
    match crate::network::optional::<CompactionFactsRequest, CompactionFactsResponse>(
        COMPACTION_FACTS,
        request,
    )
    .await
    {
        Ok(Some(response)) => response.facts,
        _ => Vec::new(),
    }
}

/// Walks the prompt-ingest chain once for a message: extensions that know
/// where it came from may enrich its content and metadata before this module
/// supplies its own fallbacks. `None` means an extension refused the message,
/// and it is not taken in.
pub(crate) async fn ingest_prompt(
    agent_id: &str,
    entry_id: String,
    content: Vec<ContentBlock>,
    extra: crate::doc::Extra,
) -> Result<Option<(Vec<ContentBlock>, crate::doc::Extra)>, String> {
    let request = PromptIngestRequest {
        agent_id: agent_id.to_string(),
        entry_id,
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        extra_json: serde_json::to_string(&extra).unwrap_or_else(|_| "{}".into()),
    };
    let ingest = crate::network::optional::<PromptIngestRequest, PromptIngestResponse>(
        PROMPT_INGEST,
        &request,
    )
    .await;
    let Ok(Some(response)) = ingest else {
        return Ok(Some((content, extra)));
    };
    if !response.accepted {
        return Ok(None);
    }
    let content = serde_json::from_str(&response.content_json).unwrap_or(content);
    let extra = serde_json::from_str(&response.extra_json).unwrap_or(extra);
    Ok(Some((content, extra)))
}

// ---- what a run needs while it lives ----

/// The fold queues of the runs this instance is driving: a machine module's
/// streamed output joins the run's own events, so it lands in the document in
/// the order it was queued.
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

/// One streamed increment of a dispatched call, queued for the fold to write
/// after the events the run queued before it. Nothing is written here.
pub(crate) async fn tool_output(request: &[u8]) {
    use crate::ride::std_workspace::ext::{ToolOutputDelta, ToolOutputEvent};
    let Ok(event) = serde_json::from_slice::<ToolOutputEvent>(request) else {
        return;
    };
    let fold = AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&event.agent_id)
        .cloned();
    if let Some(fold) = fold {
        let chunk = match &event.delta {
            ToolOutputDelta::Stdout(chunk) | ToolOutputDelta::Stderr(chunk) => chunk,
        };
        let _ = fold.send(FoldItem::ToolOutput {
            call_id: event.call_id,
            chunk: chunk.clone(),
        });
    }
}

/// What a conversation's runtime hands the fold: the host that keeps the store
/// and fans the events out.
#[derive(Clone)]
pub(crate) struct AgentHost {
    pub(crate) host: std::sync::Arc<crate::turn::RuntimeHost>,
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

/// The image work a request may need, done where the media is: the resolver and
/// the placer a conversation's model was built with.
#[derive(Clone)]
pub(crate) struct AgentImages {
    pub(crate) resolve: crate::engine::ResolveImage,
    pub(crate) place: Option<crate::engine::PlaceImage>,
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

/// Resolve or replace the images a tool result carries, with the resolver and
/// placer this conversation was built with, so a model that cannot see gets a
/// note and a seeing model gets bytes. The chain's own listeners cannot do
/// this: a bundle that owns a tool answers without calling `next`, so nobody
/// downstream ever sees the result.
pub(crate) async fn resolve_tool_images(agent_id: &str, response: &mut ToolExecuteResponse) {
    let images = AGENT_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned();
    if let Some(images) = images {
        let mut content: Vec<ContentBlock> =
            serde_json::from_str(&response.content_json).unwrap_or_default();
        crate::turn::media::normalize_content(
            &mut content,
            Some(&images.resolve),
            images.place.as_ref(),
        )
        .await;
        response.content_json = serde_json::to_string(&content).unwrap_or_else(|_| "[]".into());
    }
}

// ---- what the persistence module says without being asked ----

/// Where an agent's files live, asked by the persistence module for a
/// conversation nobody has opened here yet. Only this module can answer: an
/// agent's home is its own flat directory, and the row has to be there.
pub(crate) async fn agent_home(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let Ok(asked) = serde_json::from_slice::<crate::rpc::HomeRequest>(&request) else {
        return Err("the agent-home request did not read".to_string());
    };
    let Some(agents) = crate::state::agents() else {
        return Err("the agent module is not ready".to_string());
    };
    match agents.store().agent_home(&asked.agent_id) {
        Some(home) => Ok(crate::rpc::home_reply(&home)),
        None => Ok(crate::rpc::home_refusal(&crate::rpc::Failure {
            code: "unknown_agent".into(),
            message: format!("agent `{}` is unknown", asked.agent_id),
            status: Some(404),
            detail: None,
        })),
    }
}

/// One thing a conversation did without being asked. Whatever names an agent
/// nobody has open is dropped: a closed conversation has no run to settle and
/// no queue to hand a turn to, and opening one here would wake an agent that
/// was deliberately let rest.
pub(crate) async fn persist_event(request: Vec<u8>) {
    let Ok(event) = serde_json::from_slice::<crate::rpc::PersistEvent>(&request) else {
        return;
    };
    let agent_id = event.agent_id().to_string();
    let Some(agents) = crate::state::agents() else {
        return;
    };
    match event {
        // The rows moved: a listing re-reads the agent's row, and its screens
        // hear that something about it changed.
        crate::rpc::PersistEvent::Moved { .. } => crate::api::announce(&agent_id).await,
        crate::rpc::PersistEvent::StateImported { status, .. } => {
            let Some(agent) = agents.opened_agent(&agent_id).await else {
                return;
            };
            agent.state_imported(status).await;
        }
        crate::rpc::PersistEvent::ConfigImported { .. } => {
            let Some(agent) = agents.opened_agent(&agent_id).await else {
                return;
            };
            if let Err(err) = agent.settle_config().await {
                eprintln!("warning: agent {agent_id} config did not settle: {err}");
            }
        }
        crate::rpc::PersistEvent::InboxChanged { keep, .. } => {
            let Some(agent) = agents.opened_agent(&agent_id).await else {
                return;
            };
            agent.retain_inbox(keep.into_iter().collect());
        }
        crate::rpc::PersistEvent::InboxWaiting { .. } => {
            crate::inbox::consume(&agents, &agent_id).await;
        }
        // A screen's own stream broke: what it shows on its error line, and
        // nothing the daemon acts on.
        crate::rpc::PersistEvent::SyncFailed { .. } => {}
    }
}
