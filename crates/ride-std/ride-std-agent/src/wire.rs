//! The turn loop's tool-call wire: the one frame it still sends as a caller.
//! A tool call goes out on `ride-std::ext::tool-execute` with the `CONTINUE`
//! mark, so a swap routes it back to the instance that built the tools; the
//! listeners on that channel are every bundle that owns a tool, the dispatch
//! module, and the workspace's own fallback for a name nobody claimed.
//!
//! When the answer carries an image it comes back here to be resolved: the
//! files and the model's vision are this module's now, so a result's images are
//! read where its media lives.

use crate::onion;
use crate::ride::std_agent::agent::ToolExecuteFrame;
use crate::ride::std_provider::types::{ContentBlock, ToolCall, ToolResult, ToolResultBlock};

/// Where the host reads what a call carries, and writes what answers it.
const FRAME: &str = "frame";
const RESPONSE: &str = "response";
/// The mark that says a request continues a conversation an instance now
/// draining opened, so the `next` chain reaches whoever can answer it.
const CONTINUE: &str = "continue";

/// Runs one tool call on `ride-std::ext::tool-execute`, and hands the answer to
/// the image work when it holds one. The workspace's own listener on the tool
/// channel is always present, so a call with no response is an error, not a
/// missing fallback.
pub(crate) async fn tool_execute(frame: &ToolExecuteFrame) -> ToolExecuteFrame {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let Ok(bytes) = serde_json::to_vec(frame) else {
        return answered(frame, "the tool request did not encode");
    };
    let ctx = Context::new();
    ctx.set_value(FRAME, bytes.as_slice());
    ctx.set_value(CONTINUE, b"1".as_slice());
    if ride_network_host::emit(onion::TOOL_EXECUTE.to_string(), &ctx)
        .await
        .is_err()
    {
        return answered(frame, "the tool chain was not reached");
    }
    let Some(reply) = ctx.get_value(RESPONSE) else {
        return answered(frame, "the tool chain wrote no response");
    };
    let mut outcome: ToolExecuteFrame = match serde_json::from_slice(&reply) {
        Ok(outcome) => outcome,
        Err(err) => return answered(frame, format!("the tool's outcome did not parse: {err}")),
    };
    let content: Vec<ContentBlock> =
        serde_json::from_str(&outcome.content_json).unwrap_or_default();
    if content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image(_)))
    {
        // The chain's last listener never sees a result a bundle answered, so
        // the image work is the caller's.
        onion::resolve_tool_images(&mut outcome).await;
    }
    outcome
}

fn answered(frame: &ToolExecuteFrame, message: impl std::fmt::Display) -> ToolExecuteFrame {
    let content = vec![ContentBlock::Text(message.to_string())];
    ToolExecuteFrame {
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        is_error: true,
        handled: true,
        ..frame.clone()
    }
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
    let outcome = tool_execute(&frame).await;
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
