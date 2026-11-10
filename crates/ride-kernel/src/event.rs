use crate::entry::{Control, Entry};
use crate::types::{ContentBlock, PromptDelta, Usage};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use uuid::Uuid;

/// What an agent is doing. A run that stopped early leaves why, until the
/// agent is asked for something again or its history is replaced.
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
    /// Whether a run is in flight.
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }

    pub fn stopped(&self) -> bool {
        matches!(self, Status::Interrupted | Status::Failed(_))
    }
}

/// The agent as it is, between two changes.
pub struct View<'a, M> {
    /// From the last compaction on.
    pub history: &'a [Entry<M>],
    /// The answer or the summary being written, as far as it got: recorded
    /// as the head after `history` when it started, which it joins whole
    /// once it ends.
    pub writing: Option<&'a Entry<M>>,
    /// Oldest first, each with the id its send gave it.
    pub queue: &'a VecDeque<Queued<M>>,
    pub status: &'a Status,
}

/// What is asked of an agent. It is queued, and taken in in the order it
/// was asked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Ask<M> {
    /// A user's prompt, and the host's own about it.
    Prompt(Vec<ContentBlock>, Option<M>),
    /// A message the host sends apart from any user's words.
    Control(Control),
    /// A summary to replace the history so far.
    Compaction,
}

/// What is asked of an agent, with the id its send gave it: the id
/// [`Event::TookIn`] names when the ask is taken in. One that came from the
/// conversation document's inbox carries `from_inbox`, so a take-back that
/// removed its entry there can drop it from the queue — the document, not
/// the queue, is what says it waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued<M> {
    pub id: Uuid,
    pub ask: Ask<M>,
    pub from_inbox: bool,
}

/// What happens to an agent, in the order it happens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Event {
    /// The oldest of the inbox, the one `id` names, was taken in. A prompt is
    /// recorded first.
    TookIn(Uuid),
    /// An increment of the answer, or the summary, being written: of the
    /// head, recorded as it started.
    Delta(PromptDelta),
    /// An entry joined or settled in the history.
    Recorded,
    /// The answer `id` is writing began thinking, or gave way to what
    /// follows: the moments as the agent timed them.
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    /// What the agent does now. A run that stopped early has recorded how
    /// first.
    Status(Status),
    /// How much of the context the history takes, as the provider last
    /// counted it: none once nothing counted is left of it.
    Context(Option<Usage>),
}

/// A change to what an agent keeps, as its modules are told it.
pub enum Change<'a, M> {
    /// `entry` joined the history, after the entry `after`. An answer or a
    /// summary joins as it starts being written.
    Appended {
        entry: &'a Entry<M>,
        after: Option<Uuid>,
    },
    /// The head, an answer or a summary being written, ended as `entry`: it
    /// joins the history whole.
    Rewritten(&'a Entry<M>),
}

impl<M> Clone for Change<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Change<'_, M> {}

/// An owned, serializable [`Change`] for crossing process or Wasm module
/// boundaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeRecord<M> {
    Appended {
        entry: Entry<M>,
        after: Option<Uuid>,
    },
    Rewritten {
        entry: Entry<M>,
    },
}

impl<M: Clone> From<Change<'_, M>> for ChangeRecord<M> {
    fn from(change: Change<'_, M>) -> Self {
        match change {
            Change::Appended { entry, after } => Self::Appended {
                entry: entry.clone(),
                after,
            },
            Change::Rewritten(entry) => Self::Rewritten {
                entry: entry.clone(),
            },
        }
    }
}

impl<M> ChangeRecord<M> {
    pub fn as_change(&self) -> Change<'_, M> {
        match self {
            Self::Appended { entry, after } => Change::Appended {
                entry,
                after: *after,
            },
            Self::Rewritten { entry } => Change::Rewritten(entry),
        }
    }
}
