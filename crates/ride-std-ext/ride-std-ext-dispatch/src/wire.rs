//! Streaming remote execution wire contract (`#execute`) and local tool
//! output emission.

use crate::ride::kernel::bus::{
    self, CongestionControl, Delivery, Priority, PublishOptions, PublishTarget,
};
use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse, ToolOutputEvent};
use serde::{Deserialize, Serialize};

/// Streaming RPC channel carrying `Center -> Peer` tool executions.
pub const EXECUTE_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-ext-dispatch#execute";
/// Unary RPC channel queried by Center to read a live Peer's `machines::Identity`.
pub const IDENTITY_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-ext-dispatch#identity";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteExecuteRequest {
    pub request: ToolExecuteRequest,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteExecuteChunk {
    Output { event: ToolOutputEvent },
    Done { response: ToolExecuteResponse },
}

/// Emits one streamed `ToolOutputEvent` onto a local `tool-output` sink.
pub async fn emit_tool_output(sink: &str, event: &ToolOutputEvent) {
    let Ok(bytes) = serde_json::to_vec(event) else {
        return;
    };
    let _ = bus::publish(
        sink.to_string(),
        bytes,
        PublishOptions {
            target: PublishTarget::Local,
            ordering_key: Some(event.agent_id.clone()),
            congestion: CongestionControl::Block,
            priority: Priority::InteractiveHigh,
            express: true,
        },
    )
    .await;
}

/// Peer-side handler for `EXECUTE_CHANNEL`: runs the tool locally, streams
/// live `ToolOutputEvent` chunks via `d.reply_chunk`, terminates early if the
/// caller drops the stream (`d.wait_cancelled()`), and finishes with `Done`.
pub async fn serve_execute(d: Delivery) {
    let req: RemoteExecuteRequest = match serde_json::from_slice(&d.payload()) {
        Ok(req) => req,
        Err(err) => {
            d.fail(&format!("invalid remote execute request: {err}"));
            return;
        }
    };
    let chunk_tx = |event: ToolOutputEvent| -> bool {
        let Ok(bytes) = serde_json::to_vec(&RemoteExecuteChunk::Output { event }) else {
            return false;
        };
        d.reply_chunk(&bytes).is_ok()
    };
    let response = crate::tools::execute(
        req.request,
        req.cwd.map(std::path::PathBuf::from),
        Some(&chunk_tx),
        Some(&d),
    )
    .await;
    match serde_json::to_vec(&RemoteExecuteChunk::Done { response }) {
        Ok(bytes) => d.reply(&bytes),
        Err(err) => d.fail(&err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request() -> ToolExecuteRequest {
        ToolExecuteRequest {
            agent_id: "agent".into(),
            call_id: "call".into(),
            tool_name: "bash".into(),
            arguments_json: "{}".into(),
            vision: false,
            group: None,
            output_sink: None,
        }
    }

    #[test]
    fn remote_execute_request_and_chunks_roundtrip() {
        let req = RemoteExecuteRequest {
            request: sample_request(),
            cwd: Some("/work".into()),
        };
        let encoded = serde_json::to_value(&req).unwrap();
        let decoded: RemoteExecuteRequest = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.request.call_id, "call");
        assert_eq!(decoded.cwd.as_deref(), Some("/work"));

        let done = RemoteExecuteChunk::Done {
            response: ToolExecuteResponse {
                content_json: "[]".into(),
                is_error: false,
            },
        };
        let done_json = serde_json::to_value(&done).unwrap();
        assert_eq!(done_json["kind"], "done");
        let parsed: RemoteExecuteChunk = serde_json::from_value(done_json).unwrap();
        assert!(matches!(parsed, RemoteExecuteChunk::Done { .. }));
    }
}
