//! The persistence module's client-side contract, mirrored here because a wasm
//! module cannot link another: `crates/ride-std/ride-std-persist/src/channels.rs`
//! and `.../src/types.rs` are the source of truth, and every tag, variant name
//! and field name below must match them exactly. A drifted copy compiles on both
//! sides and fails only at runtime, which is why the mirror names the files it
//! mirrors.
//!
//! Only the operations this crate asks for are spelled here. A variant nobody
//! sends would be dead code, so the mirror grows with its callers.

use crate::client::api_error::ApiError;
use crate::protocol::status::Status;
use crate::protocol::types_ext::Extra;
use crate::protocol::wire::Failure;
use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt, Role};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use uuid::Uuid;

/// The channel a client asks its cached documents on.
pub(crate) const CLIENT_CHANNEL: &str = "ride-std::persist::client";
/// What a client is told when a document moved without it writing.
pub(crate) const EVENT_CHANNEL: &str = "ride-std::persist::event";

// ---- the shapes a conversation is kept in ----

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    Writing,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_from: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum Notice {
    Interrupted,
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    Provider(CorePrompt),
    Compaction(Compaction),
    Notice(Notice),
}

/// One record of an agent's conversation, as the document keeps it and as both
/// ends speak it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub prompt: Prompt,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

impl Record {
    /// The channel-specific context the record's prompt carries, if any.
    pub(crate) fn extra(&self) -> Extra {
        match &self.prompt {
            Prompt::Provider(prompt) => prompt.extra(),
            _ => Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub id: Uuid,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub sent_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
}

// ---- what a client asks, and what it is answered ----

/// One request a client makes of its cached documents.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum ClientRequest {
    /// Point the module at one daemon's cache root. A new link is a new copy,
    /// so whatever the previous daemon left selected is forgotten.
    Init {
        cache_root: String,
    },
    /// Select `agent_id` and start telling this side what moves.
    Select {
        agent_id: String,
    },
    Unselect,
    /// The record at `index` and the results its calls answered, in one ask.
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
    /// A write of this side's own: the state and the turn, in one write.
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
    /// Forget this agent's cached copy on disk.
    Forget {
        agent_id: String,
    },
}

/// What a client request answers with.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ClientReply {
    #[serde(default)]
    pub record: Option<Record>,
    #[serde(default)]
    pub results: Option<Vec<Record>>,
    #[serde(default)]
    pub row_count: Option<usize>,
    #[serde(default)]
    pub doc_id: Option<u64>,
    #[serde(default)]
    pub inbox: Option<Vec<InboxEntry>>,
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub stamp: Option<String>,
    #[serde(default)]
    pub id: Option<Uuid>,
    #[serde(default)]
    pub config: Option<(Option<String>, Option<String>)>,
}

/// What a client is told when a document moved.
#[derive(Debug, Clone, Deserialize)]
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
    /// A stream broke: what a screen shows on its error line.
    SyncFailed { agent_id: String, failure: Failure },
    /// A notice the daemon's own side acts on — a write that arrived from the
    /// far end of the bus — which a screen never reads.
    #[serde(other)]
    Unread,
}

// ---- the bus ----

/// The cache root the module was last pointed at, and the root it is ready for.
static ROOT: LazyLock<std::sync::Mutex<Option<String>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));
static READY: LazyLock<tokio::sync::Mutex<Option<String>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));

/// Points the module at this daemon's cache root. The first request that needs
/// a cache opens it there; the root a previous daemon was opened at is not
/// one this side keeps writing to.
pub(crate) fn point_at(cache_root: String) {
    *ROOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(cache_root);
}

/// One request of this module, answered with the reply its own variant asks
/// for. The cache is opened before the first request that needs it, and only
/// once per root.
pub(crate) async fn call(request: &ClientRequest) -> Result<ClientReply, ApiError> {
    ready().await?;
    ask(request).await
}

async fn ready() -> Result<(), ApiError> {
    let mut opened = READY.lock().await;
    let root = ROOT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| ApiError::Other("the client has no cache root yet".into()))?;
    if opened.as_deref() == Some(root.as_str()) {
        return Ok(());
    }
    ask(&ClientRequest::Init {
        cache_root: root.clone(),
    })
    .await?;
    *opened = Some(root);
    Ok(())
}

/// One request on the client channel: its bytes under `request`, its answer
/// read back from `response`, and a refusal decoded into the failure it names.
async fn ask(request: &ClientRequest) -> Result<ClientReply, ApiError> {
    let frame = serde_json::to_vec(request)?;
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ctx.set_value("request", &frame);
    crate::ride::kernel::ride_network_host::emit(CLIENT_CHANNEL.to_string(), &ctx)
        .await
        .map_err(ApiError::Other)?;
    let raw = ctx
        .get_value("response")
        .ok_or_else(|| ApiError::Other("nothing answered on the persistence channel".into()))?;
    let value: serde_json::Value = serde_json::from_slice(&raw)?;
    if let Some(refusal) = value.get("error") {
        let failure: Failure = serde_json::from_value(refusal.clone())?;
        return Err(ApiError::from(failure));
    }
    Ok(serde_json::from_value(value)?)
}
