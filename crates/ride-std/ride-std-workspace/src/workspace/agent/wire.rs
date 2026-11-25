//! The turn loop's tool-call wire: the one frame it still sends as a
//! caller. A tool call goes out on `ride-std::ext::tool-execute` with the
//! `CONTINUE` mark, so a swap routes it back to the instance that built the
//! tools, and `OPTIONAL`, so a kernel without any tool module still completes
//! and the workspace's local fallback answers. Everything else the old loop
//! asked the workspace for — history writes, live events, configuration, image
//! work — is now folded locally by the workspace before a run or reported back
//! on the caller-named sink.

use crate::ride::std_protocol::ext::ToolExecuteFrame;
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, ToolCall, ToolResult, ToolResultBlock,
};

/// Where the host reads what a call carries, and writes what answers it.
const FRAME: &str = "frame";
const RESPONSE: &str = "response";
const ERROR: &str = "error";
/// The mark that says a request continues a conversation an instance now
/// draining opened, so the `next` chain reaches whoever can answer it.
const CONTINUE: &str = "continue";

async fn call(channel: &str, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let ctx = Context::new();
    ctx.set_value(FRAME, frame);
    ctx.set_value(CONTINUE, b"1".as_slice());
    // With no tool module mounted the emit is a no-op, not a "no listener"
    // refusal — the local unknown-tool fallback below then answers the call.
    ctx.set_value(ride_std_core::frame::OPTIONAL, b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    if let Some(err) = ctx.get_value(ERROR) {
        return Err(String::from_utf8(err).unwrap_or_else(|_| "refused".into()));
    }
    Ok(ctx.get_value(RESPONSE))
}

fn encoded<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|err| err.to_string())
}

/// Runs one tool call on the single extension hook. The workspace owns the
/// unknown-tool fallback and the post-call image work locally; extensions only
/// answer the call itself.
pub(crate) async fn tool_execute(frame: &ToolExecuteFrame) -> Result<ToolExecuteFrame, String> {
    let bytes = encoded(frame)?;
    let reply = call(names::tool_execute(), &bytes).await?;
    let mut outcome: ToolExecuteFrame = match reply {
        Some(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| format!("the tool's outcome did not parse: {err}"))?,
        None => frame.clone(),
    };
    if !outcome.handled {
        let (content_json, is_error) =
            crate::onion::outcome_error(format!("unknown tool: {}", frame.tool_name));
        outcome.content_json = content_json;
        outcome.is_error = is_error;
    }
    crate::onion::resolve_tool_images(&mut outcome).await;
    Ok(outcome)
}

/// Run one tool call on `ride-std::ext::tool-execute` and read its result.
pub(crate) async fn call_tool(
    session: &str,
    call: ToolCall,
    started_at: chrono::DateTime<chrono::Utc>,
    vision: bool,
    subagent: bool,
    output_sink: Option<&str>,
) -> ToolResult {
    let frame = ToolExecuteFrame {
        state: Vec::new(),
        agent_id: session.to_string(),
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        arguments_json: call.input_json.clone(),
        content_json: String::new(),
        is_error: false,
        vision,
        subagent,
        output_sink: output_sink.map(str::to_string),
        cwd: None,
        handled: false,
        display: None,
    };
    let outcome = tool_execute(&frame)
        .await
        .unwrap_or_else(|message| ToolExecuteFrame {
            content_json: serde_json::to_string(&vec![ContentBlock::Text(message)])
                .unwrap_or_else(|_| "[]".into()),
            is_error: true,
            ..frame
        });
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
        started_at: Some(started_at.to_rfc3339()),
        ended_at: Some(chrono::Utc::now().to_rfc3339()),
    }
}

/// The wire's channel names, spelled once.
pub(crate) mod names {
    pub(crate) fn tool_execute() -> &'static str {
        ride_std_core::channels::EXT_TOOL_EXECUTE
    }
}
