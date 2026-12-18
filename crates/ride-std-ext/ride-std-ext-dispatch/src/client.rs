//! The client table's half of dispatch: tells an incoming prompt which
//! machine it is from without touching time (owned by `ride-std-time`).
//! The calls that reach this machine over `dispatch` are served by the same
//! `server::serve` the kernel table uses — on a client nothing is ever owed,
//! so every frame is a call to run.

use crate::machines;
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_agent::ext::{PromptIngestRequest, PromptIngestResponse};
use crate::ride::std_provider::types::ContentBlock;

fn has_info_prefix(content: &[ContentBlock], prefix: &str) -> bool {
    content
        .iter()
        .any(|block| matches!(block, ContentBlock::Info(text) if text.starts_with(prefix)))
}

/// `ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest`: attaches the owning
/// client's `[machine: ...]` `Info` block when a client sends a prompt.
pub(crate) async fn prompt_ingest(d: &Delivery) -> Result<Vec<u8>, String> {
    let req_raw = d.payload();
    if req_raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: PromptIngestRequest =
        serde_json::from_slice(&req_raw).map_err(|err| err.to_string())?;
    let own = machines::own();
    if own.identity.machine_code.is_empty() || has_info_prefix(&req.content, "[machine:") {
        return Ok(Vec::new());
    }
    serde_json::to_vec(&PromptIngestResponse {
        content: vec![ContentBlock::Info(format!("[machine: {}]", own.url()))],
    })
    .map_err(|err| err.to_string())
}
