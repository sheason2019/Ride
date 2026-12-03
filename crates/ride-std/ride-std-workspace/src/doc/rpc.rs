//! The persistence module's request and reply shapes, mirrored here because a
//! wasm module cannot link another: `crates/ride-std/ride-std-persist/src/channels.rs`
//! is the source of truth, and every tag, variant name and field name below
//! must match it exactly. A drifted copy compiles on both sides and fails only
//! at runtime, which is why the mirror names the file it mirrors.
//!
//! Only the operations this crate asks for are spelled here. A variant nobody
//! sends would be dead code, so the mirror grows with its callers.

use crate::doc::InboxEntry;
use crate::doc::error::RideError;
use crate::doc::status::Status;
use crate::doc::store::model::prompts;
use crate::ride::std_provider::types::PromptDelta;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// The channel the daemon-side documents are asked on.
pub(crate) const SERVER_CHANNEL: &str = "ride-std::persist::server";

/// One request of the daemon-side documents.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum ServerRequest {
    /// Where a document lives, and how this open stands over a run left
    /// writing.
    Open {
        agent_id: String,
        home: String,
        clear_writing: bool,
    },
    /// Release an agent's document and its writer: what a delete leaves.
    Close {
        agent_id: String,
    },
    /// Make every write so far reach the snapshot on disk.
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
    /// an export reads it from there instead of carrying it across the bus.
    SnapshotFile {
        agent_id: String,
    },
    /// Import the snapshot at `path` as the conversation kept under `home`.
    ImportSnapshot {
        home: String,
        path: String,
    },
}

/// The reads this crate makes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub(crate) enum ServerRead {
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
    Inbox {
        agent_id: String,
    },
    InboxHasWaiting {
        agent_id: String,
    },
}

/// The writes this crate makes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "write", rename_all = "snake_case")]
pub(crate) enum ServerWrite {
    Append {
        agent_id: String,
        record: Box<prompts::Model>,
    },
    Rewrite {
        agent_id: String,
        record: Box<prompts::Model>,
    },
    DraftApply {
        agent_id: String,
        delta: Box<PromptDelta>,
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

/// One extension namespace, read or written. Its own tag is `ext`, not `op`:
/// the request travels inside `ServerRequest::ExtState`, whose `op` tag is
/// already the outer variant's, and two `op` keys in one object read back as
/// neither.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "ext", rename_all = "snake_case")]
pub(crate) enum ExtStateRequest {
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

/// What a request answers with: one optional field per shape a reply takes, so
/// a caller reads the field it asked for.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ServerReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<Vec<prompts::Model>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<prompts::Model>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<crate::doc::status::Spent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<(Option<String>, Option<String>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<Vec<InboxEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Whether a write was taken, or whether a config names anything at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<bool>,
}

/// A refusal, as the persistence module said it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub(crate) struct Failure {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Failure {
    /// A refusal this crate made, in the shape the persistence module's
    /// refusals travel in: the workspace's answer to a home lookup crosses the
    /// bus the same way the document's refusals do.
    pub(crate) fn from_error(err: &RideError) -> Self {
        let wire: crate::doc::wire::Failure = err.into();
        Self {
            code: wire.code,
            message: wire.message,
            status: wire.status,
            detail: wire.detail,
        }
    }

    /// This refusal as the workspace's own vocabulary, keeping the code a
    /// screen switches on: a corrupt document stays `corrupt`, a file that
    /// would not write stays `io`, and anything else keeps the word it came
    /// with.
    pub(crate) fn into_ride_error(self) -> RideError {
        match self.code.as_str() {
            "corrupt" => RideError::Corrupt(self.message),
            "io" => RideError::Io(std::io::Error::other(self.message)),
            code => RideError::Persist {
                code: code.to_string(),
                message: self.message,
            },
        }
    }
}

/// What the workspace asks the persistence module, and nothing else: the frame
/// goes out on the server channel and the reply under `response` comes back.
pub(crate) async fn call(request: &ServerRequest) -> Result<ServerReply, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = crate::network::call(SERVER_CHANNEL, &frame)
        .await
        .map_err(RideError::Bus)?;
    let raw = answer
        .ok_or_else(|| RideError::Bus("nothing answered on the persistence channel".to_string()))?;
    let value: serde_json::Value = serde_json::from_slice(&raw)?;
    if let Some(refusal) = value.get("error") {
        let failure: Failure = serde_json::from_value(refusal.clone())?;
        return Err(failure.into_ride_error());
    }
    Ok(serde_json::from_value(value)?)
}

/// The home the workspace answers for `agent_id` with: what the persistence
/// module asks when it is handed a conversation nobody opened yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HomeRequest {
    pub agent_id: String,
}

pub(crate) fn home_reply(home: &std::path::Path) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "home": home.display().to_string() }))
        .unwrap_or_default()
}

/// The refusal the workspace answers `agent_id` with when it names no agent.
pub(crate) fn home_refusal(failure: &Failure) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "error": failure })).unwrap_or_default()
}

/// What a conversation tells the workspace without being asked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(crate) enum PersistEvent {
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
    SyncFailed { agent_id: String },
}

impl PersistEvent {
    pub(crate) fn agent_id(&self) -> &str {
        match self {
            Self::Moved { agent_id, .. }
            | Self::StateImported { agent_id, .. }
            | Self::ConfigImported { agent_id }
            | Self::InboxChanged { agent_id, .. }
            | Self::InboxWaiting { agent_id }
            | Self::SyncFailed { agent_id } => agent_id,
        }
    }
}

/// The snapshot file an export reads, as the path the persistence module
/// answered with.
pub(crate) fn snapshot_path(reply: &ServerReply) -> Result<PathBuf, RideError> {
    reply
        .path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| RideError::Bus("the persistence module named no snapshot file".to_string()))
}
