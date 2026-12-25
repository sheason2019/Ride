//! Streaming remote execution wire contract (`#execute`).

use crate::ride::kernel::bus::Delivery;
use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse, ToolOutputEvent};
use serde::{Deserialize, Serialize};

/// Streaming RPC channel carrying `Central -> Peer` tool executions.
pub const EXECUTE_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-ext-dispatch#execute";
/// Unary RPC channel queried by Central to read a live Peer's `machines::Identity`.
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

pub(crate) fn is_trusted_execute_caller(caller: &str) -> bool {
    caller == "ghcr.io/sheason2019/ride-std-ext-dispatch" || caller.starts_with("host/")
}

/// Peer-side handler for `EXECUTE_CHANNEL`: runs the tool locally, streams
/// live `ToolOutputEvent` chunks via `d.reply_chunk`, terminates early if the
/// caller drops the stream (`d.wait_cancelled()`), and finishes with `Done`.
pub async fn serve_execute(d: Delivery) {
    let caller = d.meta().caller;
    if !is_trusted_execute_caller(&caller) {
        d.fail(&format!(
            "forbidden: caller `{caller}` cannot invoke remote dispatch execute"
        ));
        return;
    }
    let req: RemoteExecuteRequest = match serde_json::from_slice(&d.payload()) {
        Ok(req) => req,
        Err(err) => {
            d.fail(&format!("invalid remote execute request: {err}"));
            return;
        }
    };
    if let Err(err) = d
        .require_permission(
            "tools/exec".to_string(),
            Some(req.request.tool_name.clone()),
        )
        .await
    {
        d.fail(&err);
        return;
    }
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

    #[test]
    fn trusted_execute_caller_allows_only_dispatch_and_host() {
        assert!(is_trusted_execute_caller(
            "ghcr.io/sheason2019/ride-std-ext-dispatch"
        ));
        assert!(is_trusted_execute_caller("host/host"));
        assert!(!is_trusted_execute_caller("local/attacker"));
        assert!(!is_trusted_execute_caller(
            "ghcr.io/sheason2019/ride-std-chat"
        ));
    }
}
