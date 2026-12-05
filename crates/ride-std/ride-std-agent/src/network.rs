//! The agent's end of `ride-network`: one call out to another module's
//! channel, one request emitted to a callback sink, the tool chain a turn walks
//! for every call its loop makes, the system prompt it asks for, and the
//! monotonic clock it waits on.
//!
//! Everything here is one emit and one read of the reply, so the spellings —
//! `request`, `response`, the marks `continue`/`optional`/`callback` — live in
//! this file once instead of in every caller.

use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_agent::agent::{MakeInstructionRequest, MakeInstructionResponse};
use crate::ride::std_provider::types::ToolResultBlock;
use crate::ride::std_provider::types::{ContentBlock, Prompt, Role, ToolCall, ToolResult};
use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};

/// Where the host reads what a call carries, and writes what answers it. A
/// stream's own frame spells the same key, so it is this one.
pub(crate) const REQUEST: &str = "request";
const RESPONSE: &str = "response";
/// The mark that says a request continues a conversation an instance now
/// draining opened, so the `next` chain reaches whoever can answer it.
const CONTINUE: &str = "continue";
/// The mark that says a listener nobody mounted is not an error.
const OPTIONAL: &str = "optional";
/// The mark that says the bus should route this to whoever opened the stream
/// that is waiting for it.
const CALLBACK: &str = "callback";

const MAKE_INSTRUCTION: &str = "ride-std::agent::make-instruction";
const TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
const COMPACTION_FACTS: &str = "ride-std::ext::compaction-facts";

/// Collect extra tool specs from every mounted extension bundle.
pub(crate) async fn extend_catalog(
    request: &ToolCatalogRequest,
) -> Vec<crate::ride::std_provider::types::ToolSpec> {
    match optional::<ToolCatalogRequest, ToolCatalogResponse>(TOOL_CATALOG, request).await {
        Ok(Some(response)) => response.specs,
        _ => Vec::new(),
    }
}

/// Collect extra facts to preserve across compaction from mounted extension bundles.
pub(crate) async fn compaction_facts(request: &CompactionFactsRequest) -> Vec<String> {
    match optional::<CompactionFactsRequest, CompactionFactsResponse>(COMPACTION_FACTS, request)
        .await
    {
        Ok(Some(response)) => response.facts,
        _ => Vec::new(),
    }
}

/// A request on `channel`, answered by whatever listener owns it: the request
/// goes out under `request` and the reply is read back from `response`. None
/// means nobody answered, which is a listener that is not mounted rather than
/// a refusal.
pub(crate) async fn call(channel: &str, request: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value(REQUEST, request);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value(RESPONSE))
}

/// A request with the `continue` mark: it reaches the listeners of a turn whose
/// instance is draining, so a swap still answers with the tools it built.
async fn call_continue(channel: &str, request: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value(REQUEST, request);
    ctx.set_value(CONTINUE, b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value(RESPONSE))
}

/// Sends `frame` on `channel` over the kernel `egress` bus, addressed to `to`
/// when it names a peer.
pub(crate) async fn egress(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    ctx.set_value("channel", channel.as_bytes());
    ctx.set_value(REQUEST, frame.as_bytes());
    if let Some(to) = to {
        ctx.set_value("to", to.as_bytes());
    }
    ride_network_host::emit("egress".to_string(), &ctx)
        .await
        .is_ok()
}

/// A callback request: written on its own context, marked so the bus routes it
/// to whoever opened the stream that is waiting for it.
pub(crate) async fn callback(channel: &str, request: &[u8]) {
    let ctx = Context::new();
    ctx.set_value(REQUEST, request);
    ctx.set_value(CALLBACK, b"1".as_slice());
    let _ = ride_network_host::emit(channel.to_string(), &ctx).await;
}

/// A request with the `optional` mark: a hook nobody subscribed to is not an
/// error, and the host completes the emit without a response. The caller's
/// request and the answer are separate types — the hook reads the question and
/// writes the answer.
pub(crate) async fn optional<Req, Resp>(
    channel: &str,
    request: &Req,
) -> Result<Option<Resp>, String>
where
    Req: serde::Serialize,
    Resp: serde::de::DeserializeOwned,
{
    let bytes = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value(REQUEST, &bytes);
    ctx.set_value(OPTIONAL, b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    match ctx.get_value(RESPONSE) {
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|err| err.to_string()),
        None => Ok(None),
    }
}

/// Wait on this component's monotonic clock, without yielding for a zero wait.
pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

/// The system prompt for this agent, as the one `Role::System` prompt the model
/// is handed. The loop asks for it once per run and once per fold.
pub(crate) async fn system_prompt(
    agent_id: &str,
    subagent: bool,
    context_window: Option<u32>,
) -> Result<Prompt, String> {
    let request = MakeInstructionRequest {
        agent_id: agent_id.to_string(),
        subagent,
        context_window,
    };
    let bytes = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let reply = call(MAKE_INSTRUCTION, &bytes)
        .await?
        .ok_or_else(|| "the instructions module wrote no response".to_string())?;
    let response: MakeInstructionResponse = serde_json::from_slice(&reply)
        .map_err(|err| format!("the instructions did not parse: {err}"))?;
    if response.prompt.is_empty() {
        return Err("the instructions module answered without a prompt".to_string());
    }
    Ok(Prompt::new(
        Role::System,
        vec![ContentBlock::Text(response.prompt)],
    ))
}

/// The chain every tool call walks.
const TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";

fn answered(message: impl std::fmt::Display) -> ToolExecuteResponse {
    let content = vec![ContentBlock::Text(message.to_string())];
    ToolExecuteResponse {
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        is_error: true,
    }
}

/// Run one tool call on `ride-std::ext::tool-execute`, normalize any returned
/// images, and return its result.
pub(crate) async fn call_tool(
    media: &crate::media::Media,
    call: ToolCall,
    vision: bool,
    subagent: bool,
    agent_id: &str,
) -> ToolResult {
    let request = ToolExecuteRequest {
        agent_id: agent_id.to_string(),
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        arguments_json: call.input_json.clone(),
        vision,
        subagent,
        output_sink: Some(crate::turn::journal::TOOL_OUTPUT.to_string()),
    };
    let outcome = match serde_json::to_vec(&request) {
        Ok(bytes) => match call_continue(TOOL_EXECUTE, &bytes).await {
            Ok(Some(reply)) => match serde_json::from_slice::<ToolExecuteResponse>(&reply) {
                Ok(mut outcome) => {
                    let mut content: Vec<ContentBlock> =
                        serde_json::from_str(&outcome.content_json).unwrap_or_default();
                    if content
                        .iter()
                        .any(|block| matches!(block, ContentBlock::Image(_)))
                    {
                        crate::turn::media::normalize_content(
                            &mut content,
                            media,
                            agent_id,
                            vision,
                        )
                        .await;
                        outcome.content_json =
                            serde_json::to_string(&content).unwrap_or_else(|_| "[]".into());
                    }
                    outcome
                }
                Err(err) => answered(format!("the tool's outcome did not parse: {err}")),
            },
            Ok(None) => answered(format!("unknown tool: {}", call.name)),
            Err(_) => answered("the tool chain was not reached"),
        },
        Err(_) => answered("the tool request did not encode"),
    };
    let is_error = outcome.is_error;
    let content = serde_json::from_str::<Vec<ContentBlock>>(&outcome.content_json)
        .unwrap_or_else(|_| vec![ContentBlock::Text(outcome.content_json)]);
    ToolResult {
        tool_use_id: call.id,
        name: call.name,
        content: content
            .into_iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(ToolResultBlock::Text(text)),
                ContentBlock::Image(source) => Some(ToolResultBlock::Image(source)),
                _ => None,
            })
            .collect(),
        is_error,
        // The fold stamps both when it writes the record, next to the
        // `ToolStart` it already gave this call's id.
        started_at: None,
        ended_at: None,
    }
}
