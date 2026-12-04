//! The channels this module listens on, and the request/reply shapes that
//! travel under them.
//!
//! Two ends speak to one module: the workspace (the daemon's side) and the
//! client (a screen's side). Each names channels of its own, so a frame that
//! belongs to one side cannot reach the other. The `agent-events` stream is the
//! one channel both ends hear, because it is the wire between them.

use crate::types::{InboxEntry, Record, Status};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Requests the workspace and agent make of the daemon-side documents.
pub const SERVER_CHANNEL: &str = "ride-std::persist::server";
/// Domain events emitted by `ride-std-agent` and projected into Loro here.
pub const AGENT_EVENT_CHANNEL: &str = "ride-std::agent::event";
/// Requests a client makes of its cached documents.
pub const CLIENT_CHANNEL: &str = "ride-std::persist::client";
/// What a side is told when a document moved without it writing.
pub const EVENT_CHANNEL: &str = "ride-std::persist::event";
/// The reverse lookup the daemon side makes for an agent nobody opened yet:
/// where that agent's files live. Answered by the workspace.
pub const HOME_CHANNEL: &str = "ride-std::persist::agent-home";
/// The conversation stream itself: what a client subscribes to and writes on.
pub const AGENT_EVENTS: &str = "agent-events";
/// The channel a frame goes out on: the host's socket transport writes it.
pub const EGRESS: &str = "egress";

/// What the daemon side asks the workspace: where an agent's files live, since
/// only the workspace walks the `sub-agent/` tree that names them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeRequest {
    pub agent_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HomeReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
}

// ---- the daemon side ----

/// Where a document lives, and how this open stands over a run left writing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRequest {
    pub agent_id: String,
    /// The owner's directory as this side sees it: the daemon gives an
    /// absolute path under `/host`, a client its `/bundle/cache` root.
    pub home: String,
    /// Whether this open owns the document and repairs a run left writing. A
    /// reader's open never touches a busy state.
    pub clear_writing: bool,
}

/// One request the workspace makes. One variant per operation, so the
/// workspace asks in the terms it already has — a record, an inbox entry, a
/// status — and never in document bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ServerRequest {
    Open(OpenRequest),
    Close {
        agent_id: String,
    },
    Flush {
        agent_id: String,
    },
    /// Whether `home`'s conversation holds a run a dead process left busy.
    NeedsRecovery {
        home: String,
    },
    /// Counts one cold-boot recovery attempt against the breaker and answers
    /// whether recovery may proceed.
    RecordRecovery {
        agent_id: String,
        now_secs: i64,
    },
    Read(ServerRead),
    ExtState(ExtStateRequest),
    /// Compact and flush `agent_id`'s snapshot, and answer where the file is:
    /// an export reads it there instead of carrying it across the bus.
    SnapshotFile {
        agent_id: String,
    },
    /// Import the snapshot at `path` as the conversation kept under `home`: a
    /// bundle import lands it whole rather than through the wire, and nothing
    /// has to be open for a conversation to arrive.
    ImportSnapshot {
        home: String,
        path: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub enum ServerRead {
    Context {
        agent_id: String,
    },
    Page {
        agent_id: String,
        before: Option<Uuid>,
        limit: u32,
    },
    RecordById {
        agent_id: String,
        id: Uuid,
    },
    /// Every record whose own JSON names `query`, case-insensitively, up to
    /// `limit` of them: what an audit searches a whole conversation for.
    Search {
        agent_id: String,
        query: String,
        limit: u32,
    },
    RecordAt {
        agent_id: String,
        at: usize,
    },
    RowCount {
        agent_id: String,
    },
    LastCreatedAt {
        agent_id: String,
    },
    Spent {
        agent_id: String,
    },
    State {
        agent_id: String,
    },
    Inbox {
        agent_id: String,
    },
}

/// One domain event emitted by `ride-std-agent` on `ride-std::agent::event`
/// and projected onto the daemon's Loro conversation document here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentEvent {
    EntryAppended {
        agent_id: String,
        record: Box<Record>,
    },
    EntryRewritten {
        agent_id: String,
        record: Box<Record>,
    },
    DraftDelta {
        agent_id: String,
        delta: Box<crate::ride::std_provider::types::PromptDelta>,
    },
    ToolOutput {
        agent_id: String,
        call_id: String,
        chunk: String,
    },
    ThinkingMarked {
        agent_id: String,
        started_at: Option<chrono::DateTime<chrono::Utc>>,
        ended_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    DraftEnded {
        agent_id: String,
    },
    StatusChanged {
        agent_id: String,
        status: Status,
    },
    ConfigChanged {
        agent_id: String,
        model: Option<String>,
        effort: Option<String>,
    },
    InboxQueued {
        agent_id: String,
        entry: Box<InboxEntry>,
    },
    InboxRemoved {
        agent_id: String,
        id: String,
    },
    RecoveryReset {
        agent_id: String,
    },
}

impl AgentEvent {
    pub fn agent_id(&self) -> &str {
        match self {
            AgentEvent::EntryAppended { agent_id, .. }
            | AgentEvent::EntryRewritten { agent_id, .. }
            | AgentEvent::DraftDelta { agent_id, .. }
            | AgentEvent::ToolOutput { agent_id, .. }
            | AgentEvent::ThinkingMarked { agent_id, .. }
            | AgentEvent::DraftEnded { agent_id }
            | AgentEvent::StatusChanged { agent_id, .. }
            | AgentEvent::ConfigChanged { agent_id, .. }
            | AgentEvent::InboxQueued { agent_id, .. }
            | AgentEvent::InboxRemoved { agent_id, .. }
            | AgentEvent::RecoveryReset { agent_id } => agent_id,
        }
    }
}

/// One extension namespace, read or written. Its own tag is `ext`, not `op`:
/// the request travels inside `ServerRequest::ExtState`, whose `op` tag is
/// already the outer variant's, and two `op` keys in one object read back as
/// neither.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "ext", rename_all = "snake_case")]
pub enum ExtStateRequest {
    Get {
        agent_id: String,
        namespace: String,
    },
    Set {
        agent_id: String,
        namespace: String,
        value_json: String,
    },
    Delete {
        agent_id: String,
        namespace: String,
    },
}

/// What a daemon-side request answers with: one optional field per shape a
/// reply can take, so a caller reads the field it asked for instead of
/// matching a variant first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<Vec<Record>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<crate::types::Spent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<Vec<InboxEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<bool>,
}

// ---- the client side ----

/// One request a client makes of its cached documents.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClientRequest {
    /// Point the module at one daemon's cache root. A new link is a new copy,
    /// so whatever the previous daemon left selected is forgotten.
    Init {
        cache_root: String,
    },
    /// Select `agent_id`: open its cached copy, subscribe its stream from the
    /// version held, and start telling this side what moves.
    Select {
        agent_id: String,
    },
    Unselect,
    /// The rows a screen draws for `index`: the record there and the results
    /// its calls answered, in one ask.
    Rows {
        agent_id: String,
        index: usize,
    },
    /// The conversation as it stands: its identity, length, inbox and state.
    Snapshot {
        agent_id: String,
    },
    /// What the live state beside the rows comes to, stamped so a screen can
    /// tell a token that moved nothing from a state that did.
    LiveStamp {
        agent_id: String,
    },
    Inbox {
        agent_id: String,
    },
    /// Forget this agent's cached copy on disk.
    Forget {
        agent_id: String,
    },
}

/// What a client request answers with.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<Vec<Record>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<Vec<InboxEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<(Option<String>, Option<String>)>,
}

// ---- what a client is told ----

/// What a client is told when its cached copy moved or its sync stream broke.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum PersistEvent {
    /// The document moved. `whole` says every row is news; otherwise the
    /// `changed` rows and, when `listing` is set, the length that moved.
    Moved {
        agent_id: String,
        whole: bool,
        listing: Option<usize>,
        changed: Vec<usize>,
    },
    /// A stream broke: what a screen shows on its error line.
    SyncFailed {
        agent_id: String,
        failure: crate::wire::Failure,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_event_round_trips_through_json() {
        let event = AgentEvent::StatusChanged {
            agent_id: "alice".into(),
            status: Status::Interrupted,
        };
        let text = serde_json::to_string(&event).expect("an event serializes");
        let read: AgentEvent = serde_json::from_str(&text).expect("an event reads back");
        assert!(matches!(
            read,
            AgentEvent::StatusChanged {
                status: Status::Interrupted,
                ..
            }
        ));
    }

    /// A search is one read of the server request, tagged twice: `op` names
    /// the family, `read` names the search itself.
    #[test]
    fn a_search_read_names_both_of_its_tags() {
        let request = ServerRequest::Read(ServerRead::Search {
            agent_id: "alice".into(),
            query: "needle".into(),
            limit: 7,
        });
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&request).expect("a request serializes"))
                .expect("a frame");
        assert_eq!(frame["op"], "read");
        assert_eq!(frame["read"], "search");
        assert_eq!(frame["agent_id"], "alice");
        assert_eq!(frame["query"], "needle");
        assert_eq!(frame["limit"], 7);
        let read: ServerRequest = serde_json::from_value(frame).expect("a request reads back");
        assert!(matches!(
            read,
            ServerRequest::Read(ServerRead::Search { agent_id, query, limit })
                if agent_id == "alice" && query == "needle" && limit == 7
        ));
    }

    #[test]
    fn a_failed_status_keeps_its_message_across_the_wire() {
        let event = AgentEvent::StatusChanged {
            agent_id: "alice".into(),
            status: Status::Failed("no model".into()),
        };
        let text = serde_json::to_string(&event).expect("an event serializes");
        let read: AgentEvent = serde_json::from_str(&text).expect("an event reads back");
        assert!(matches!(
            read,
            AgentEvent::StatusChanged { status: Status::Failed(message), .. }
                if message == "no model"
        ));
    }

    /// The extension request travels inside the server request, so the two
    /// tags must differ: an `op` inside an `op` writes one repeated key, and
    /// the frame that reads it back gets whichever the parser kept.
    #[test]
    fn an_ext_state_request_keeps_its_own_tag_inside_the_server_one() {
        let get = ServerRequest::ExtState(ExtStateRequest::Get {
            agent_id: "alice".into(),
            namespace: "persona".into(),
        });
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&get).expect("a request serializes"))
                .expect("a frame");
        assert_eq!(frame["op"], "ext_state");
        assert_eq!(frame["ext"], "get");
        assert_eq!(frame["agent_id"], "alice");
        assert_eq!(frame["namespace"], "persona");
        let read: ServerRequest = serde_json::from_value(frame).expect("a request reads back");
        assert!(
            matches!(
                read,
                ServerRequest::ExtState(ExtStateRequest::Get { agent_id, namespace })
                    if agent_id == "alice" && namespace == "persona"
            ),
            "an ext get survives the wire"
        );

        let set = ServerRequest::ExtState(ExtStateRequest::Set {
            agent_id: "alice".into(),
            namespace: "persona".into(),
            value_json: "{\"text\":\"hi\"}".into(),
        });
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&set).expect("a request serializes"))
                .expect("a frame");
        assert_eq!(frame["op"], "ext_state");
        assert_eq!(frame["ext"], "set");
        let read: ServerRequest = serde_json::from_value(frame).expect("a request reads back");
        assert!(
            matches!(
                read,
                ServerRequest::ExtState(ExtStateRequest::Set { value_json, .. })
                    if value_json == "{\"text\":\"hi\"}"
            ),
            "an ext set survives the wire"
        );

        let delete = ServerRequest::ExtState(ExtStateRequest::Delete {
            agent_id: "alice".into(),
            namespace: "persona".into(),
        });
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&delete).expect("a request serializes"))
                .expect("a frame");
        assert_eq!(frame["op"], "ext_state");
        assert_eq!(frame["ext"], "delete");
        let read: ServerRequest = serde_json::from_value(frame).expect("a request reads back");
        assert!(
            matches!(
                read,
                ServerRequest::ExtState(ExtStateRequest::Delete { namespace, .. })
                    if namespace == "persona"
            ),
            "an ext delete survives the wire"
        );
    }
}
