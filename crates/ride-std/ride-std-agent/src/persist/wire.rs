//! The persistence module's shapes, mirrored here because a wasm module cannot
//! link another: `crates/ride-std/ride-std-persist/src` is the source of truth,
//! and every tag, variant name and field name below must match it exactly. A
//! drifted copy compiles on both sides and fails only at runtime, which is why
//! the mirror names the file it mirrors.
//!
//! Only the operations this module asks for are spelled here. A variant nobody
//! sends would be dead code, so the mirror grows with its callers.

use crate::doc::status::{Spent, Status};
use crate::doc::{Body, InboxEntry, State};
use crate::engine::Entry;
use crate::ride::std_provider::types::{PromptDelta, Usage};
use crate::store::StoreError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The channel the daemon-side documents are asked on.
pub(crate) const SERVER_CHANNEL: &str = "ride-std::persist::server";
/// The channel this module emits domain events on for persistence projection.
pub(crate) const AGENT_EVENT_CHANNEL: &str = "ride-std::agent::event";
/// The reverse lookup this module answers for an agent nobody opened yet:
/// where that agent's files live.
pub(crate) const HOME_CHANNEL: &str = "ride-std::persist::agent-home";

/// One request of the daemon-side documents.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum ServerRequest {
    Open {
        agent_id: String,
        home: String,
        clear_writing: bool,
    },
    Close {
        agent_id: String,
    },
    Flush {
        agent_id: String,
    },
    NeedsRecovery {
        home: String,
    },
    RecordRecovery {
        agent_id: String,
        now_secs: i64,
    },
    Read(ServerRead),
}

/// The reads this module makes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub(crate) enum ServerRead {
    Context { agent_id: String },
    RecordById { agent_id: String, id: Uuid },
    RecordAt { agent_id: String, at: usize },
    RowCount { agent_id: String },
    LastCreatedAt { agent_id: String },
    Spent { agent_id: String },
    State { agent_id: String },
    Inbox { agent_id: String },
}

/// Domain events emitted by this module on [`AGENT_EVENT_CHANNEL`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(crate) enum AgentEvent {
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
        delta: Box<PromptDelta>,
    },
    ToolOutput {
        agent_id: String,
        call_id: String,
        chunk: String,
    },
    ThinkingMarked {
        agent_id: String,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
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

/// What a request answers with: one optional field per shape a reply takes, so
/// a caller reads the field it asked for.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ServerReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<Vec<Record>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<Spent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<Vec<InboxEntry>>,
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
    /// This refusal as the agent's own vocabulary, keeping the code a caller
    /// switches on: a corrupt document stays `corrupt`, a file that would not
    /// write stays `io`, and anything else keeps the word it came with.
    pub(crate) fn into_store_error(self) -> StoreError {
        match self.code.as_str() {
            "corrupt" => StoreError::Corrupt(self.message),
            "io" => StoreError::Io(std::io::Error::other(self.message)),
            code => StoreError::Persist {
                code: code.to_string(),
                message: self.message,
            },
        }
    }
}

/// One row of an agent's conversation, as the document keeps it: the mirror
/// of `ride-std-persist`'s `Record`, and therefore of the JSON on the wire. A
/// field that moves here moves in the snapshot, and nothing compiles the two
/// together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub prompt: Body,
    /// What this row cost, inline in the JSON as the four counters it holds.
    #[serde(flatten)]
    pub tokens: Tokens,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

/// The four counters one row carries. They are one value, and every caller
/// reads them together, so they travel as one field that flattens into the
/// row's own JSON object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
}

impl Tokens {
    /// The usage this row reported, when it reported anything at all.
    fn usage(self) -> Option<Usage> {
        let usage = Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
        };
        usage.counted().then_some(usage)
    }
}

impl Record {
    /// The wire record one entry writes; the persistence projector fills
    /// `parent_id` from the document's current tail when appending.
    pub(crate) fn of(entry: &Entry) -> Self {
        let usage = entry.usage.unwrap_or(Usage {
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
        });
        Self {
            id: entry.id,
            parent_id: None,
            created_at: entry.at,
            prompt: entry.body.clone(),
            tokens: Tokens {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cache_read_tokens: usage.cache_read_tokens,
                cache_write_tokens: usage.cache_write_tokens,
            },
            state: entry.state,
            thinking_started_at: entry.thinking_started_at,
            thinking_ended_at: entry.thinking_ended_at,
        }
    }
}

impl From<Record> for Entry {
    fn from(record: Record) -> Self {
        Entry {
            id: record.id,
            at: record.created_at,
            body: record.prompt,
            usage: record.tokens.usage(),
            state: record.state,
            thinking_started_at: record.thinking_started_at,
            thinking_ended_at: record.thinking_ended_at,
        }
    }
}

/// The home this module answers `agent_id` with: what the persistence module
/// asks when it is handed a conversation nobody opened yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HomeRequest {
    pub agent_id: String,
}

pub(crate) fn home_reply(home: &std::path::Path) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "home": home.display().to_string() }))
        .unwrap_or_default()
}

/// The refusal this module answers `agent_id` with when it names no agent.
pub(crate) fn home_refusal(failure: &Failure) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "error": failure })).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Prompt, Role};

    fn row() -> Record {
        Record {
            id: Uuid::from_u128(1),
            parent_id: Some(Uuid::from_u128(0)),
            created_at: Utc::now(),
            prompt: Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text("hi".into())],
            )),
            tokens: Tokens {
                input_tokens: Some(7),
                output_tokens: Some(3),
                cache_read_tokens: None,
                cache_write_tokens: Some(1),
            },
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    /// The counters stay inline: a reader of the snapshot and a writer of the
    /// document both see four fields on the row, not one object.
    #[test]
    fn the_counters_flatten_into_the_row() {
        let frame: serde_json::Value = serde_json::to_value(row()).expect("a row serializes");
        assert_eq!(frame["input_tokens"], serde_json::json!(7));
        assert_eq!(frame["cache_write_tokens"], serde_json::json!(1));
        assert!(frame.get("tokens").is_none(), "no nested object");
        let read: Record = serde_json::from_value(frame).expect("a row reads back");
        assert_eq!(
            Entry::from(read).usage.and_then(|usage| usage.input_tokens),
            Some(7)
        );
    }

    #[test]
    fn a_row_that_reported_nothing_carries_no_usage() {
        let mut row = row();
        row.tokens = Tokens::default();
        let entry = Entry::from(row);
        assert_eq!(entry.usage, None);
    }

    /// A row and the entry it came from are the same record: the fields the
    /// document keeps are the fields the turn reads.
    #[test]
    fn an_entry_survives_the_round_trip() {
        let entry = Entry::from(row());
        let wrote = Record::of(&entry);
        assert_eq!(wrote.parent_id, None);
        assert_eq!(Entry::from(wrote), entry);
    }
}
