//! The client table's half of dispatch: tells an incoming prompt which
//! machine it is from without touching time (owned by `ride-std-time`).
//! The calls that reach this machine over `dispatch` are served by the same
//! `server::serve` the kernel table uses — on a client nothing is ever owed,
//! so every frame is a call to run.

use crate::machines;
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{PromptIngestRequest, PromptIngestResponse};

fn has_info_prefix(content: &[ContentBlock], prefix: &str) -> bool {
    content
        .iter()
        .any(|block| matches!(block, ContentBlock::Info(text) if text.starts_with(prefix)))
}

/// `ride-std::ext::prompt-ingest`: attaches the owning client's `[machine: ...]`
/// `Info` block when a client sends a prompt.
pub(crate) async fn prompt_ingest(ctx: &Context) -> Result<(), String> {
    ctx.next().await?;
    let mut content = match ctx.get_value("response") {
        Some(raw) => {
            serde_json::from_slice::<PromptIngestResponse>(&raw)
                .map_err(|err| err.to_string())?
                .content
        }
        None => {
            let Some(req_raw) = ctx.get_value("request") else {
                return Ok(());
            };
            serde_json::from_slice::<PromptIngestRequest>(&req_raw)
                .map_err(|err| err.to_string())?
                .content
        }
    };
    let own = machines::own();
    if !own.identity.machine_code.is_empty() && !has_info_prefix(&content, "[machine:") {
        content.insert(0, ContentBlock::Info(format!("[machine: {}]", own.url())));
    }
    let encoded =
        serde_json::to_vec(&PromptIngestResponse { content }).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}
