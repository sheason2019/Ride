//! The dispatch wire, both ends of it: a call leaves as a `DispatchMessage` on
//! the `dispatch` channel, addressed to the uid of the machine it names; that
//! machine runs it with the tools a local call gets and answers with the
//! response it ended as. `call_id` is the task id, and it names which call a
//! response completes. Who owes what — the server's table of calls out to a
//! machine — is the server's; what travels is here.

use crate::ride::kernel::bus::{self, RequestOptions};
use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse, ToolOutputEvent};

/// The channel a dispatch travels on, in both directions.
pub const CHANNEL: &str = "#wire";

/// What travels on `dispatch`, tagged by which end of a call it is: the
/// request a caller sends — with the directory it runs in, which is this
/// module's own business and not part of the tool contract — or the response
/// the machine that ran it sends back.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchMessage {
    Request {
        #[serde(flatten)]
        request: ToolExecuteRequest,
        cwd: Option<String>,
    },
    Output {
        event: ToolOutputEvent,
    },
    Response {
        call_id: String,
        response: ToolExecuteResponse,
    },
}

/// Send `message` to `to` on the dispatch channel; whether a wire took it.
pub async fn send(to: &str, message: &DispatchMessage) -> bool {
    let Ok(body) = serde_json::to_string(message) else {
        return false;
    };
    let Ok(payload) = serde_json::to_vec(&serde_json::json!({
        "channel": CHANNEL,
        "to": to,
        "body": body,
    })) else {
        return false;
    };
    bus::request(
        "host/kernel#egress".to_string(),
        payload,
        RequestOptions {
            allow_draining: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    .is_ok()
}

/// Emits one streamed `ToolOutputEvent` onto a local `tool-output` sink.
pub async fn emit_tool_output(sink: &str, event: &ToolOutputEvent) {
    let Ok(bytes) = serde_json::to_vec(event) else {
        return;
    };
    let _ = bus::publish(sink.to_string(), bytes, Some(event.agent_id.clone())).await;
}

/// A call that reached this machine: run it here, with the tools a local call
/// gets, and send `peer` the response it ended as.
pub async fn answer_call(peer: &str, request: ToolExecuteRequest, cwd: Option<String>) {
    let call_id = request.call_id.clone();
    let response = crate::run_local(request, cwd, Some(peer)).await;
    send(peer, &DispatchMessage::Response { call_id, response }).await;
}

#[cfg(test)]
mod tests {
    use super::DispatchMessage;
    use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse};

    fn request() -> ToolExecuteRequest {
        ToolExecuteRequest {
            agent_id: "agent".into(),
            call_id: "call".into(),
            tool_name: "bash".into(),
            arguments_json: "{}".into(),
            vision: false,
            subagent: false,
            output_sink: None,
        }
    }

    /// The directory a call runs in is this module's own: it rides beside the
    /// flattened request, and the request keeps the shape the other modules
    /// speak.
    #[test]
    fn a_request_carries_its_cwd_beside_the_flattened_tool_request() {
        let message = DispatchMessage::Request {
            request: request(),
            cwd: Some("/work".into()),
        };
        let encoded = serde_json::to_value(&message).expect("a message is serializable");
        assert_eq!(
            encoded,
            serde_json::json!({
                "kind": "request",
                "agent_id": "agent",
                "call_id": "call",
                "tool_name": "bash",
                "arguments_json": "{}",
                "vision": false,
                "subagent": false,
                "output_sink": null,
                "cwd": "/work",
            })
        );
        let decoded: DispatchMessage =
            serde_json::from_value(encoded).expect("what was written is read back");
        let DispatchMessage::Request { request, cwd } = decoded else {
            panic!("a request decodes as a request");
        };
        assert_eq!(request.agent_id, "agent");
        assert_eq!(cwd.as_deref(), Some("/work"));
    }

    #[test]
    fn a_response_carries_the_call_id_and_the_outcome() {
        let message = DispatchMessage::Response {
            call_id: "call".into(),
            response: ToolExecuteResponse {
                content_json: "[]".into(),
                is_error: false,
            },
        };
        let encoded = serde_json::to_value(&message).expect("a message is serializable");
        assert_eq!(
            encoded,
            serde_json::json!({
                "kind": "response",
                "call_id": "call",
                "response": { "content_json": "[]", "is_error": false },
            })
        );
    }
}
