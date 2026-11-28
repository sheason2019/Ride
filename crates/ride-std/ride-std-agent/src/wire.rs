//! The turn loop's tool-call wire: the frames it still sends as a caller. A
//! tool call goes out on `ride-std::ext::tool-execute` with the `CONTINUE`
//! mark, so a swap routes it back to the instance that built the tools; the
//! workspace's own listener on that channel supplies the unknown-tool fallback
//! for a call nobody owned. When the answer carries an image, it goes on to
//! `ride-std::core::tool-result` — also marked `continue` — so the workspace
//! resolves or replaces images where the files and the model's vision are.
//! A result without images makes no second call. Everything else the old loop
//! asked the workspace for — history writes, live events, configuration — is
//! now folded there from the events on the caller-named sink.

use crate::ride::std_protocol::ext::ToolExecuteFrame;
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, ToolCall, ToolResult, ToolResultBlock,
};

/// Where the host reads what a call carries, and writes what answers it.
const FRAME: &str = "frame";
const RESPONSE: &str = "response";
/// The mark that says a request continues a conversation an instance now
/// draining opened, so the `next` chain reaches whoever can answer it.
const CONTINUE: &str = "continue";
/// Where the workspace resolves the images a tool result carries.
const TOOL_RESULT: &str = "ride-std::core::tool-result";

fn encoded<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|err| err.to_string())
}

fn decoded(bytes: &[u8]) -> Result<ToolExecuteFrame, String> {
    serde_json::from_slice(bytes).map_err(|err| format!("the tool's outcome did not parse: {err}"))
}

/// Runs one tool call on `ride-std::ext::tool-execute`, decodes the chain's
/// answer, and hands it to the workspace when it holds an image. The
/// workspace's own listener on the tool channel is always present, so a call
/// with no response is an error, not a missing fallback.
pub(crate) async fn tool_execute(frame: &ToolExecuteFrame) -> Result<ToolExecuteFrame, String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let bytes = encoded(frame)?;
    let ctx = Context::new();
    ctx.set_value(FRAME, bytes.as_slice());
    ctx.set_value(CONTINUE, b"1".as_slice());
    ride_network_host::emit(names::tool_execute().to_string(), &ctx).await?;
    let reply = ctx
        .get_value(RESPONSE)
        .ok_or_else(|| "the tool chain wrote no response".to_string())?;
    let outcome = decoded(&reply)?;
    let content: Vec<ContentBlock> =
        serde_json::from_str(&outcome.content_json).unwrap_or_default();
    if !content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image(_)))
    {
        return Ok(outcome);
    }
    // A bundle that owns a tool short-circuits the chain, so the innermost
    // listener never sees this result: ask the workspace to do its image work.
    let bytes = encoded(&outcome)?;
    let ctx = Context::new();
    ctx.set_value(FRAME, bytes.as_slice());
    ctx.set_value(CONTINUE, b"1".as_slice());
    ride_network_host::emit(TOOL_RESULT.to_string(), &ctx).await?;
    let reply = ctx
        .get_value(RESPONSE)
        .ok_or_else(|| "the workspace wrote no tool result".to_string())?;
    decoded(&reply)
}

/// Run one tool call on `ride-std::ext::tool-execute` and read its result.
pub(crate) async fn call_tool(
    session: &str,
    call: ToolCall,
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
        // The fold stamps both when it writes the record, next to the
        // `ToolStart` it already gave this call's id.
        started_at: None,
        ended_at: None,
    }
}

/// The wire's channel names, spelled once.
pub(crate) mod names {
    pub(crate) fn tool_execute() -> &'static str {
        "ride-std::ext::tool-execute"
    }
}
