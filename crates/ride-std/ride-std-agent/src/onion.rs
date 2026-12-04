//! The onion this module sits in: the hooks it emits to optional bundles, and
//! the fold queue a dispatched call's streamed output joins.
//!
//! What the workspace used to do on the loop's behalf — folding a call's
//! streamed output into the conversation, naming an agent's home — is here now,
//! because the streams and the documents are here.

use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, PromptIngestRequest, PromptIngestResponse,
    ToolCatalogRequest, ToolCatalogResponse,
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

// ---- what the persistence module says without being asked ----

/// Where an agent's files live, asked by the persistence module for a
/// conversation nobody has opened here yet. Only this module can answer: an
/// agent's home is its own flat directory, and the row has to be there.
pub(crate) async fn agent_home(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let Ok(asked) = serde_json::from_slice::<crate::persist::HomeRequest>(&request) else {
        return Err("the agent-home request did not read".to_string());
    };
    let Some(agents) = crate::lifecycle::agents() else {
        return Err("the agent module is not ready".to_string());
    };
    match agents.store().agent_home(&asked.agent_id) {
        Some(home) => Ok(crate::persist::home_reply(&home)),
        None => Ok(crate::persist::home_refusal(&crate::persist::Failure {
            code: "unknown_agent".into(),
            message: format!("agent `{}` is unknown", asked.agent_id),
            status: Some(404),
            detail: None,
        })),
    }
}
