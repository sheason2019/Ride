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

/// Requests the workspace makes of the daemon-side documents.
pub const SERVER_CHANNEL: &str = "ride-std::persist::server";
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
    Read(ServerRead),
    Write(ServerWrite),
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
    Entries {
        agent_id: String,
    },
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
    RecordAt {
        agent_id: String,
        at: usize,
    },
    RowCount {
        agent_id: String,
    },
    LastId {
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
    Config {
        agent_id: String,
    },
    Writing {
        agent_id: String,
    },
    Inbox {
        agent_id: String,
    },
    InboxHasWaiting {
        agent_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "write", rename_all = "snake_case")]
pub enum ServerWrite {
    Append {
        agent_id: String,
        record: Box<Record>,
    },
    Rewrite {
        agent_id: String,
        record: Box<Record>,
    },
    DraftApply {
        agent_id: String,
        delta: Box<crate::ride::std_provider::types::PromptDelta>,
    },
    DraftOutput {
        agent_id: String,
        call_id: String,
        chunk: String,
    },
    DraftThinking {
        agent_id: String,
        started_at: Option<chrono::DateTime<chrono::Utc>>,
        ended_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    DraftEnd {
        agent_id: String,
    },
    SetState {
        agent_id: String,
        status: Status,
    },
    SetConfig {
        agent_id: String,
        model: Option<String>,
        effort: Option<String>,
    },
    RecordRecovery {
        agent_id: String,
        now_secs: i64,
    },
    ResetRecovery {
        agent_id: String,
    },
    InboxAppend {
        agent_id: String,
        entry: Box<InboxEntry>,
    },
    InboxMarkTaken {
        agent_id: String,
        id: String,
    },
    InboxReleaseTaken {
        agent_id: String,
    },
    InboxRemove {
        agent_id: String,
        id: String,
    },
    ClearWriting {
        agent_id: String,
    },
}

impl ServerWrite {
    pub fn agent_id(&self) -> &str {
        match self {
            ServerWrite::Append { agent_id, .. }
            | ServerWrite::Rewrite { agent_id, .. }
            | ServerWrite::DraftApply { agent_id, .. }
            | ServerWrite::DraftOutput { agent_id, .. }
            | ServerWrite::DraftThinking { agent_id, .. }
            | ServerWrite::DraftEnd { agent_id }
            | ServerWrite::SetState { agent_id, .. }
            | ServerWrite::SetConfig { agent_id, .. }
            | ServerWrite::RecordRecovery { agent_id, .. }
            | ServerWrite::ResetRecovery { agent_id }
            | ServerWrite::InboxAppend { agent_id, .. }
            | ServerWrite::InboxMarkTaken { agent_id, .. }
            | ServerWrite::InboxReleaseTaken { agent_id }
            | ServerWrite::InboxRemove { agent_id, .. }
            | ServerWrite::ClearWriting { agent_id } => agent_id,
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
    pub id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<crate::types::Spent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<(Option<String>, Option<String>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writing: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<Vec<InboxEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<bool>,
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
    /// A write of this side's own: the state and the turn, in one write, so a
    /// pass woken by the state finds the turn to run on already there.
    AskWithTurn {
        agent_id: String,
        entry: Box<InboxEntry>,
    },
    Withdraw {
        agent_id: String,
    },
    SetState {
        agent_id: String,
        status: Status,
    },
    SetConfig {
        agent_id: String,
        model: Option<String>,
        effort: Option<String>,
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
    pub id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<(Option<String>, Option<String>)>,
}

// ---- what a side is told ----

/// What a side is told when a document moved: the move a screen applies to its
/// rows, and — on the daemon's side — the writes only it can act on.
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
    /// A state written from the far end: a client's wish the daemon acts on.
    StateImported { agent_id: String, status: Status },
    /// A model or effort written from the far end: the daemon settles the
    /// conversation on it.
    ConfigImported { agent_id: String },
    /// The inbox as the far end left it: the entries named are the ones it
    /// kept, and the daemon takes back whatever it holds that is not among
    /// them — a message a screen withdrew.
    InboxChanged { agent_id: String, keep: Vec<Uuid> },
    /// A turn landed in the inbox: the daemon's pass wakes and takes it.
    InboxWaiting { agent_id: String },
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
    fn a_server_request_round_trips_through_json() {
        let request = ServerRequest::Write(ServerWrite::SetState {
            agent_id: "alice".into(),
            status: Status::Interrupted,
        });
        let text = serde_json::to_string(&request).expect("a request serializes");
        let read: ServerRequest = serde_json::from_str(&text).expect("a request reads back");
        assert!(matches!(
            read,
            ServerRequest::Write(ServerWrite::SetState {
                status: Status::Interrupted,
                ..
            })
        ));
    }

    #[test]
    fn a_failed_status_keeps_its_message_across_the_wire() {
        let event = PersistEvent::StateImported {
            agent_id: "alice".into(),
            status: Status::Failed("no model".into()),
        };
        let text = serde_json::to_string(&event).expect("an event serializes");
        let read: PersistEvent = serde_json::from_str(&text).expect("an event reads back");
        assert!(matches!(
            read,
            PersistEvent::StateImported { status: Status::Failed(message), .. }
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

    #[test]
    fn a_config_import_names_its_agent_and_tag() {
        let event = PersistEvent::ConfigImported {
            agent_id: "alice".into(),
        };
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&event).expect("an event serializes"))
                .expect("a frame");
        assert_eq!(frame["event"], "config_imported");
        assert_eq!(frame["agent_id"], "alice");
        let read: PersistEvent = serde_json::from_value(frame).expect("an event reads back");
        assert!(matches!(read, PersistEvent::ConfigImported { agent_id } if agent_id == "alice"));
    }

    #[test]
    fn an_inbox_change_carries_the_entry_ids_kept() {
        let kept = [Uuid::new_v4(), Uuid::new_v4()];
        let event = PersistEvent::InboxChanged {
            agent_id: "alice".into(),
            keep: kept.to_vec(),
        };
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&event).expect("an event serializes"))
                .expect("a frame");
        assert_eq!(frame["event"], "inbox_changed");
        assert_eq!(frame["agent_id"], "alice");
        assert_eq!(frame["keep"].as_array().map(Vec::len), Some(2));
        let read: PersistEvent = serde_json::from_value(frame).expect("an event reads back");
        assert!(matches!(read, PersistEvent::InboxChanged { keep, .. } if keep == kept));
    }

    #[test]
    fn an_inbox_waiting_names_its_agent_and_tag() {
        let event = PersistEvent::InboxWaiting {
            agent_id: "alice".into(),
        };
        let frame: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&event).expect("an event serializes"))
                .expect("a frame");
        assert_eq!(frame["event"], "inbox_waiting");
        assert_eq!(frame["agent_id"], "alice");
        assert!(
            frame.get("keep").is_none(),
            "a waiting turn names no entries"
        );
        let read: PersistEvent = serde_json::from_value(frame).expect("an event reads back");
        assert!(matches!(read, PersistEvent::InboxWaiting { agent_id } if agent_id == "alice"));
    }
}
