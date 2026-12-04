//! The onion this module sits in: the hooks it emits to optional bundles, and
//! the fold queue a dispatched call's streamed output joins.
//!
//! What the workspace used to do on the loop's behalf — folding a call's
//! streamed output into the conversation, naming an agent's home — is here now,
//! because the streams and the documents are here.

use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
};

/// The hook that adds a bundle's own tools to a turn's catalog.
const TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
/// The hook that adds a bundle's own facts to a compaction summary.
const COMPACTION_FACTS: &str = "ride-std::ext::compaction-facts";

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
