//! The dispatch feed: one call from a peer, executed on this machine by
//! `ride-mod-coding` through the local `EXT_TOOL_EXECUTE` bus. This module
//! never copies a tool implementation — that would duplicate the coding
//! bundle and blow the copy-paste gate.

use futures::StreamExt;
use std::time::Duration;

use crate::machines::{DispatchFrame, DispatchStream, MachineCall};
use ride_std_core::channel::ToolExecuteFrame;
use ride_std_core::channels::EXT_TOOL_EXECUTE;
use uuid::Uuid;

/// One call against this machine's tools, held to its budget.
pub(crate) fn run(call: MachineCall, _budget: Duration) -> DispatchStream {
    async_stream::stream! {
        use crate::ride::kernel::ride_network_host::{self, Context};
        let ctx = Context::new();
        let frame = ToolExecuteFrame {
            state: Vec::new(),
            agent_id: call.caller.agent_id.clone(),
            call_id: Uuid::new_v4().to_string(),
            tool_name: call.tool.clone(),
            arguments_json: serde_json::to_string(&call.input).unwrap_or_else(|_| "{}".into()),
            content_json: String::new(),
            is_error: false,
            vision: call.caller.vision,
            subagent: call.caller.subagent,
            output_sink: None,
            cwd: call.caller.cwd.as_ref().map(|p| p.display().to_string()),
            handled: false,
            display: None,
        };
        let bytes = match serde_json::to_vec(&frame) {
            Ok(bytes) => bytes,
            Err(err) => {
                yield DispatchFrame::Error(err.to_string());
                return;
            }
        };
        ctx.set_value("frame", bytes.as_slice());
        if let Err(err) = ride_network_host::emit(EXT_TOOL_EXECUTE.to_string(), &ctx).await {
            yield DispatchFrame::Error(err);
            return;
        }
        if let Some(err) = ctx.get_value("error") {
            yield DispatchFrame::Error(String::from_utf8_lossy(&err).into_owned());
            return;
        }
        match ctx.get_value("response") {
            Some(raw) => match serde_json::from_slice::<ToolExecuteFrame>(&raw) {
                Ok(answer) => {
                    let content: Vec<ride_std_core::types::ContentBlock> =
                        serde_json::from_str(&answer.content_json).unwrap_or_default();
                    if answer.is_error {
                        let text = content
                            .into_iter()
                            .filter_map(|block| match block {
                                ride_std_core::types::ContentBlock::Text { text } => Some(text),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        yield DispatchFrame::Error(text);
                    } else {
                        yield DispatchFrame::Done(content);
                    }
                }
                Err(err) => yield DispatchFrame::Error(err.to_string()),
            },
            None => yield DispatchFrame::Error("no tool answered the dispatched call".into()),
        }
    }
    .boxed()
}
