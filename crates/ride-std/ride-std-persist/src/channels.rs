//! The channels this module listens on, and the request/reply shapes that
//! travel under them (defined in `wit/persist.wit`).

pub use crate::ride::std_agent::events::{
    AgentEvent, ContextMessage, NoticeAppendedEvent, OwedToolResultsEvent, RecordCutEvent,
    RecoveryPromptEvent, StatusChangedEvent, ToolOutputEvent,
};
pub use crate::ride::std_persist::types::{
    ClientReply, ClientRequest, ClientResponse, ExtStateRequest, ExtStateResponse, MovedEvent,
    PersistEvent, RecoveryAction, RowsReply, ServerReply, ServerRequest, ServerResponse,
    SnapshotReply, SyncFailedEvent,
};

pub fn is_streaming(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::DraftDelta(_) | AgentEvent::ThinkingMarked(_) | AgentEvent::ToolOutput(_)
    )
}

/// Requests the workspace, agent, and subagents make of the daemon-side documents.
pub const SERVER_CHANNEL: &str = "ride-std::persist::server";
/// Context resolution requests from `ride-std-agent`.
pub const RESOLVE_CONTEXT_CHANNEL: &str = "ride-std::agent::resolve-context";
/// Domain events emitted by `ride-std-agent` and projected into conversations here.
pub const AGENT_EVENT_CHANNEL: &str = "ride-std::agent::event";
/// Streamed tool output chunks from extension bundles, projected directly onto
/// open running tool-result records.
pub const TOOL_OUTPUT_CHANNEL: &str = "ride-std::ext::tool-output";
/// Requests a client makes of its cached documents.
pub const CLIENT_CHANNEL: &str = "ride-std::persist::client";
/// Controlled extension state channel (owned by `ride-std-persist-server`).
pub const CORE_EXT_STATE: &str = "ride-std::core::ext-state";
/// What a side is told when a document moved without it writing.
pub const EVENT_CHANNEL: &str = "ride-std::persist::event";
/// The conversation stream itself: what a client subscribes to and writes on.
pub const AGENT_EVENTS: &str = "agent-events";
/// The channel a frame goes out on: the host's socket transport writes it.
pub const EGRESS: &str = "egress";

impl AgentEvent {
    pub fn agent_id(&self) -> &str {
        match self {
            AgentEvent::UserPrompt(ev) => &ev.agent_id,
            AgentEvent::AssistantStarted(ev) => &ev.agent_id,
            AgentEvent::DraftDelta(ev) => &ev.agent_id,
            AgentEvent::ThinkingMarked(ev) => &ev.agent_id,
            AgentEvent::AssistantFinished(ev) => &ev.agent_id,
            AgentEvent::ToolStarted(ev) => &ev.agent_id,
            AgentEvent::ToolOutput(ev) => &ev.agent_id,
            AgentEvent::ToolFinished(ev) => &ev.agent_id,
            AgentEvent::Compacted(ev) => &ev.agent_id,
            AgentEvent::NoticeAppended(ev) => &ev.agent_id,
            AgentEvent::RecordCut(ev) => &ev.agent_id,
            AgentEvent::OwedToolResults(ev) => &ev.agent_id,
            AgentEvent::RecoveryPrompted(ev) => &ev.agent_id,
            AgentEvent::StatusChanged(ev) => &ev.agent_id,
            AgentEvent::InboxQueued(ev) => &ev.agent_id,
            AgentEvent::InboxRemoved(ev) => &ev.agent_id,
            AgentEvent::AgentDeleted(agent_id) | AgentEvent::TurnDetached(agent_id) => agent_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_agent::events::StatusChangedEvent;
    use crate::ride::std_persist::types::{ExtStateKey, ExtStateWrite, SearchRead};
    use crate::types::Status;

    #[test]
    fn an_agent_event_round_trips_through_json() {
        let event = AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: "alice".into(),
            status: Status::Interrupted,
            inbox_id: None,
        });
        let text = serde_json::to_string(&event).expect("an event serializes");
        let read: AgentEvent = serde_json::from_str(&text).expect("an event reads back");
        assert!(matches!(
            read,
            AgentEvent::StatusChanged(StatusChangedEvent {
                status: Status::Interrupted,
                ..
            })
        ));
    }

    #[test]
    fn a_search_read_round_trips_through_wit_variant() {
        let request = ServerRequest::Search(SearchRead {
            agent_id: "alice".into(),
            query: "needle".into(),
            limit: 7,
        });
        let text = serde_json::to_string(&request).expect("a request serializes");
        let read: ServerRequest = serde_json::from_str(&text).expect("a request reads back");
        assert!(matches!(
            read,
            ServerRequest::Search(SearchRead {
                agent_id,
                query,
                limit
            }) if agent_id == "alice" && query == "needle" && limit == 7
        ));
    }

    #[test]
    fn a_failed_status_keeps_its_message_across_the_wire() {
        let event = AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: "alice".into(),
            status: Status::Failed("no model".into()),
            inbox_id: None,
        });
        let text = serde_json::to_string(&event).expect("an event serializes");
        let read: AgentEvent = serde_json::from_str(&text).expect("an event reads back");
        assert!(matches!(
            read,
            AgentEvent::StatusChanged(StatusChangedEvent {
                status: Status::Failed(message),
                ..
            }) if message == "no model"
        ));
    }

    #[test]
    fn server_and_client_responses_round_trip() {
        let ok = ServerResponse::Ok(ServerReply::Text(Some("hello".into())));
        let text = serde_json::to_string(&ok).unwrap();
        assert_eq!(serde_json::from_str::<ServerResponse>(&text).unwrap(), ok);

        let err = ClientResponse::Err(crate::wire::Failure::new("unknown_agent", "missing"));
        let text = serde_json::to_string(&err).unwrap();
        assert_eq!(serde_json::from_str::<ClientResponse>(&text).unwrap(), err);
    }

    #[test]
    fn ext_state_request_matches_wit_wire_shape() {
        let get_raw = serde_json::json!({
            "Get": { "agent_id": "alice", "namespace": "persona" }
        });
        let get: ExtStateRequest = serde_json::from_value(get_raw).expect("ext get reads");
        assert!(matches!(
            get,
            ExtStateRequest::Get(ExtStateKey { agent_id, namespace })
                if agent_id == "alice" && namespace == "persona"
        ));

        let set_raw = serde_json::json!({
            "Set": {
                "agent_id": "alice",
                "namespace": "persona",
                "value_json": "{\"text\":\"hi\"}"
            }
        });
        let set: ExtStateRequest = serde_json::from_value(set_raw).expect("ext set reads");
        assert!(matches!(
            set,
            ExtStateRequest::Set(ExtStateWrite { value_json, .. }) if value_json == "{\"text\":\"hi\"}"
        ));
    }
}
