//! The shapes a conversation is kept and spoken in: one record of a history,
//! the prompt variants a record holds, an inbox entry, and what a run and its
//! spend came to.
//!
//! These are the wire shapes as much as the stored ones: the workspace and the
//! client each keep their own copy of the same records, and JSON is the only
//! contract between them and this module — a field that moves here moves in
//! their serde shapes, and nothing compiles them together.

use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// One extension namespace's value, or one record's extra metadata: a JSON
/// object the document keeps field by field.
pub type Extra = BTreeMap<String, serde_json::Value>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    Writing,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    Provider(CorePrompt),
    Compaction(Compaction),
    Notice(Notice),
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
    pub fn usage(&self) -> Option<crate::ride::std_provider::types::Usage> {
        let usage = crate::ride::std_provider::types::Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
        };
        (!usage.is_empty()).then_some(usage)
    }

    pub fn content(&self) -> &[ContentBlock] {
        match &self.prompt {
            Prompt::Provider(prompt) => &prompt.content,
            Prompt::Compaction(compaction) => &compaction.content,
            Prompt::Notice(_) => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub id: Uuid,
    pub role: crate::ride::std_provider::types::Role,
    pub content: Vec<ContentBlock>,
    pub sent_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
}

/// What an agent is doing. The document holds one word for it; the message a
/// failure carries is kept beside it, so a screen can say why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

impl Status {
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }
}

/// How a conversation's tokens were spent, as the document accumulates them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

/// What moved in a conversation's rows since the event before: another
/// document standing here is every row's news; otherwise the listing's new
/// length (when it changed) and every row whose view changed, by index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowMove {
    Whole,
    Rows {
        listing: Option<usize>,
        changed: Vec<usize>,
    },
}

/// The most rows one move may name before the move is said whole: a name list
/// longer than this is every row anyway, and a screen reading it pays for the
/// enumeration to save nothing.
pub const MAX_NAMED_ROWS: usize = 1024;
