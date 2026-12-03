//! The frames `ride-std::agent::api` carries, and the listener that answers
//! them.
//!
//! The frames are bare JSON, not WIT. A listing's agent row has an exact JSON
//! shape the gateway serves untouched — a WIT record would rename every field
//! on the way through, and the whole point of this channel is that the answer
//! is already what a screen reads.

use crate::doc::status::AgentView;
use crate::ride::std_provider::types::ContentBlock;
use crate::store::StoreError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod server;

pub(crate) use server::{announce, fetch_providers, handle};

/// The channel the workspace asks this module on.
pub(crate) const API: &str = "ride-std::agent::api";
/// The channel this module names when an agent it holds has moved.
pub(crate) const CHANGED: &str = "ride-std::agent::changed";
/// Where this module reads the providers the workspace owns before anything
/// pushed them.
pub(crate) const PROVIDERS: &str = "ride-std::workspace::providers";

/// One ask of this module. One variant per operation, so a caller spells what
/// it wants and never a document byte.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Request {
    /// Refresh the provider table a model, its endpoint and its effort resolve
    /// against. The file itself stays the workspace's.
    SetProviders {
        providers: serde_json::Value,
    },
    Create {
        name: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        media_owner: Option<String>,
        #[serde(default)]
        subagent: bool,
    },
    Get {
        id: String,
        #[serde(default)]
        open: bool,
    },
    List,
    /// An atomic write of the row: every `None` leaves its field alone, every
    /// `Some(None)` clears it.
    Put {
        id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        model: Option<Option<String>>,
        #[serde(default)]
        effort: Option<Option<String>>,
        #[serde(default)]
        description: Option<Option<String>>,
        #[serde(default)]
        avatar: Option<Option<String>>,
        #[serde(default)]
        avatar_data_url: Option<String>,
        #[serde(default)]
        media_owner: Option<Option<String>>,
        #[serde(default)]
        subagent: Option<bool>,
    },
    Delete {
        id: String,
    },
    Post {
        id: String,
        content: Vec<ContentBlock>,
        #[serde(default)]
        extra: serde_json::Value,
        #[serde(default)]
        notification: bool,
        /// Where the turn's ending is posted back, when the caller waits for
        /// it. The run is subscribed *before* the turn is queued, so a turn
        /// that ends at once cannot finish before its watcher is listening.
        #[serde(default)]
        watch_sink: Option<String>,
    },
    WatchFinish {
        id: String,
        item_id: String,
        sink_channel: String,
    },
    HistoryPage {
        id: String,
        #[serde(default)]
        before: Option<Uuid>,
        limit: u32,
    },
    HistoryRecord {
        id: String,
        record_id: Uuid,
    },
    SearchHistory {
        id: String,
        query: String,
        limit: u32,
    },
    ExtStateGet {
        id: String,
        namespace: String,
    },
    ExtStateSet {
        id: String,
        namespace: String,
        value_json: String,
    },
    ExtStateDelete {
        id: String,
        namespace: String,
    },
    /// Compact and flush `id`'s snapshot, answering where the file is: an
    /// export reads it there rather than carrying tens of megabytes over the
    /// bus.
    SnapshotFile {
        id: String,
    },
    ImportSnapshot {
        id: String,
        path: String,
    },
    /// The directory `owner` keeps its media in, for a range read or a bundle
    /// packing files straight off the disk.
    MediaDir {
        owner: String,
    },
    MediaWrite {
        owner: String,
        relative: String,
        bytes_base64: String,
    },
}

/// What a request answers with.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    Views(Vec<AgentView>),
    View(Box<AgentView>),
    Entries(Vec<crate::engine::Entry>),
    Entry(Box<crate::engine::Entry>),
    ItemId {
        item_id: Uuid,
    },
    Path {
        path: String,
    },
    ValueJson {
        value_json: Option<String>,
    },
    /// Whether an interrupt found a run to stop.
    Interrupted {
        running: bool,
    },
    Done {},
}

/// What a request is refused with: the code a caller switches on and the HTTP
/// status it becomes. A bare message would lose both.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ApiFailure {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl ApiFailure {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status,
        }
    }

    /// The HTTP status a store refusal becomes, and the word a screen switches
    /// on. The vocabulary is the same one the gateway served directly before
    /// this channel existed, so no screen changes.
    pub(crate) fn from_store(err: &StoreError) -> Self {
        let (code, status) = match err {
            StoreError::UnknownAgent { .. } => ("unknown_agent", 404),
            StoreError::AgentNameTaken { .. } => ("agent_name_taken", 409),
            StoreError::UnknownModel { .. } => ("unknown_model", 400),
            StoreError::NoModel { .. } => ("no_model", 400),
            StoreError::Usage { .. } => ("usage", 400),
            StoreError::Corrupt(_) => ("corrupt", 500),
            StoreError::Io(_) => ("io", 500),
            StoreError::Json(_) => ("json", 500),
            StoreError::Agent(_) => ("agent", 500),
            StoreError::Persist { code, .. } => (code.as_str(), 500),
            StoreError::Bus(_) => ("bus", 500),
        };
        Self::new(code, err.to_string(), status)
    }
}

/// The frame that answers a request: `response` on success, `error` on a
/// refusal. One of the two is always present, so a caller never reads silence
/// as success.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Reply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiFailure>,
}

impl Answer {
    pub(crate) fn ok(reply: Reply) -> Vec<u8> {
        serde_json::to_vec(&Self {
            response: Some(reply),
            error: None,
        })
        .unwrap_or_default()
    }

    pub(crate) fn failed(failure: ApiFailure) -> Vec<u8> {
        serde_json::to_vec(&Self {
            response: None,
            error: Some(failure),
        })
        .unwrap_or_default()
    }
}

/// The frame this module emits on `ride-std::agent::changed`: which agent
/// moved, so the workspace re-reads its row and pushes it to its screens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ChangedFrame {
    pub agent_id: String,
}

/// The frame this module asks for on `ride-std::workspace::providers`, and the
/// answer: the `providers` table of the config the workspace owns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ProvidersFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<serde_json::Value>,
}
