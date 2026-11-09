use crate::agent::Status;
use crate::entry::{Control, Entry};
use chrono::{DateTime, Utc};
use ride_ai::{ContentBlock, PromptDelta, Usage};
use uuid::Uuid;

/// What is asked of an agent. It is queued, and taken in in the order it
/// was asked.
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Clone)]
pub struct Queued<M> {
    pub id: Uuid,
    pub ask: Ask<M>,
    pub from_inbox: bool,
}

/// What happens to an agent, in the order it happens.
#[derive(Debug, Clone)]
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

/// A change to what an agent keeps, as its store is told it.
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
