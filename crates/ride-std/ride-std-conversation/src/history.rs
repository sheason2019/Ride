//! An agent's history as it is kept: its conversation, one Loro document per
//! agent under the agent's own directory. The conversation is the whole
//! truth — there is no head to point at it, so a rewind ends it at a record
//! and a fork copies what it holds up to one.
//!
//! Every read is taken from the document, oldest first. The document is
//! linear: a record's place is the one before it in the list, and what came
//! after a rewind is gone.

use super::prompt;
use crate::conversation::Conversation;
use crate::error::RideError;
use crate::store::model::prompts;
use crate::{SenderInfo, State};
use chrono::{DateTime, Utc};
use ride_std_core::types::Usage;
use serde::{Deserialize, Serialize};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// What an agent's requests were counted, added up: each none where no
/// request reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

impl Spent {
    /// Adds in what one request was counted.
    pub fn add(&mut self, usage: Usage) {
        fn add(total: &mut Option<u64>, count: Option<u32>) {
            if let Some(count) = count {
                *total = Some(total.unwrap_or(0) + u64::from(count));
            }
        }
        add(&mut self.input_tokens, usage.input_tokens);
        add(&mut self.output_tokens, usage.output_tokens);
        add(&mut self.cache_read_tokens, usage.cache_read_tokens);
        add(&mut self.cache_write_tokens, usage.cache_write_tokens);
    }
}

/// One record as it is read back: the words kept of it, in slices a caller can
/// page through, and where it stands between its neighbours.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRead {
    pub record: Uuid,
    pub at: DateTime<Utc>,
    pub sender: Option<SenderInfo>,
    pub state: State,
    pub parent: Option<Uuid>,
    pub next: Option<Uuid>,
    /// Unicode character slice of the stored prompt's JSON. A partial slice
    /// may not itself be valid JSON; follow next_offset to continue.
    pub content: String,
    pub offset: usize,
    pub total_chars: usize,
    pub next_offset: Option<usize>,
}

/// The history of one agent.
#[derive(Clone)]
pub struct History {
    agent_id: String,
    conversation: Conversation,
}

impl Deref for History {
    type Target = Conversation;

    fn deref(&self) -> &Self::Target {
        &self.conversation
    }
}

impl History {
    /// A history over in-memory records, for tests and imports that have no
    /// directory yet.
    pub fn from_records(
        agent_id: &str,
        records: &[crate::store::model::prompts::Model],
    ) -> Result<Self, RideError> {
        Ok(Self {
            agent_id: agent_id.to_string(),
            conversation: Conversation::from_records(records)?,
        })
    }

    /// The directory an agent's conversation is kept in, inside its own
    /// directory.
    pub fn conversation(home: &Path) -> PathBuf {
        home.join("conversation")
    }

    /// Opens agent `agent_id`'s history, kept under `home`, or an empty one
    /// if it has none yet.
    pub async fn open(home: &Path, agent_id: &str) -> Result<Self, RideError> {
        Ok(Self {
            agent_id: agent_id.to_string(),
            conversation: Conversation::open(Self::conversation(home)).await?,
        })
    }

    /// Writes `snapshot` as the whole conversation kept under `home`: what an
    /// import of an agent leaves, its self included.
    pub async fn write_snapshot(home: &Path, snapshot: &[u8]) -> Result<(), RideError> {
        Conversation::write_snapshot(Self::conversation(home), snapshot).await
    }

    /// The whole conversation as a document, history and all: what a client
    /// that holds none reads. Exporting a long one is heavy, so it runs off
    /// the runtime — a worker held here carries no stream frame until it
    /// returns.
    pub async fn snapshot(&self) -> Result<Vec<u8>, RideError> {
        self.conversation.snapshot()
    }

    /// Takes the message `id` out of the conversation's inbox, without
    /// waiting: what the take-in of it brings. The take-in cannot
    /// wait on a disk write, so the write is kept the way a streaming
    /// increment is; nothing taken out when there was no such entry.
    pub fn inbox_taken(&self, id: &str) {
        if let Err(err) = self.conversation.inbox_take_out(id) {
            eprintln!(
                "warning: agent {} could not take an inbox entry out: {err}",
                self.agent_id
            );
        }
    }

    /// At most `limit` records of the conversation, oldest first: those just
    /// before `before`, or the last ones without it.
    pub async fn page(
        &self,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<prompts::Model>, RideError> {
        let entries = self.conversation.entries();
        let end = match before {
            Some(record) => entries
                .iter()
                .position(|entry| entry.id == record)
                .ok_or_else(|| self.unknown(record))?,
            None => entries.len(),
        };
        let start = end.saturating_sub(limit as usize);
        Ok(entries[start..end].to_vec())
    }

    /// The record `record` as it is kept, characters `offset..` of it up to
    /// `max_chars`: the whole of what was said, compaction included, rather
    /// than what a summary of it claims.
    pub async fn read_record(
        &self,
        record: Uuid,
        offset: usize,
        max_chars: usize,
    ) -> Result<RecordRead, RideError> {
        let entries = self.entries();
        let at = entries
            .iter()
            .position(|entry| entry.id == record)
            .ok_or_else(|| self.unknown(record))?;
        let original = &entries[at];
        let text = serde_json::to_string(&original.prompt)?;
        let total_chars = text.chars().count();
        if offset > total_chars {
            return Err(RideError::Usage {
                usage: "audit: offset must not exceed total_chars".into(),
            });
        }
        let content: String = text
            .chars()
            .skip(offset)
            .take(max_chars.clamp(1, 8000))
            .collect();
        let end = offset + content.chars().count();
        Ok(RecordRead {
            record,
            at: original.created_at,
            sender: original.sender.clone(),
            state: original.state,
            parent: entries[..at].last().map(|entry| entry.id),
            next: entries.get(at + 1).map(|entry| entry.id),
            content,
            offset,
            total_chars,
            next_offset: (end < total_chars).then_some(end),
        })
    }

    /// What the agent goes on from: its conversation from the last compaction
    /// on, or all of it before the first, oldest first.
    pub async fn context(&self) -> Result<Vec<prompts::Model>, RideError> {
        Ok(context_of(&self.conversation.entries()))
    }

    /// Adds `record` and makes it the conversation's end.
    pub async fn insert(&self, record: prompts::Model) -> Result<(), RideError> {
        self.conversation.append(&record).await
    }

    /// Writes `record`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub async fn rewrite(&self, record: prompts::Model) -> Result<(), RideError> {
        self.conversation.rewrite(&record).await
    }

    /// Adds the record `id`, sent by `sender`, after the end, and makes it
    /// the end.
    /// The record the conversation ends at.
    pub fn unknown(&self, record: Uuid) -> RideError {
        RideError::UnknownRecord {
            agent_id: self.agent_id.clone(),
            id: record,
        }
    }
}

/// What an agent goes on from: from the last compaction on, or all of it
/// before the first, oldest first.
fn context_of(entries: &[prompts::Model]) -> Vec<prompts::Model> {
    let start = entries.iter().rposition(prompt::compacts).unwrap_or(0);
    entries[start..].to_vec()
}
