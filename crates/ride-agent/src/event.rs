use crate::agent::Status;
use crate::entry::{Control, Entry};
use chrono::{DateTime, Utc};
use ride_ai::{ContentBlock, PromptDelta, ToolCall, ToolResult, Usage};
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
/// [`Event::TookIn`] names when the ask is taken in.
#[derive(Debug, Clone)]
pub struct Queued<M> {
    pub id: Uuid,
    pub ask: Ask<M>,
}

/// What happens to an agent, in the order it happens.
#[derive(Debug, Clone)]
pub enum Event<M> {
    /// Something joined the inbox.
    Queued(Ask<M>),
    /// The oldest of the inbox, the one `id` names, was taken in. A prompt is
    /// recorded first.
    TookIn(Uuid),
    /// The inbox entry `id` names was taken back, never to be taken in: its
    /// mark goes with it, for the take-in that removes an entry will never
    /// come for this one.
    Withdrew(Uuid),
    /// An increment of the answer, or the summary, being written: of the
    /// head, recorded as it started.
    Delta(PromptDelta),
    /// `entry` joined the history, after the entry `after`. An answer or a
    /// summary is told as it starts being written, and again, with the same
    /// id, as it ends.
    Recorded {
        entry: Entry<M>,
        after: Option<Uuid>,
    },
    /// The answer `id` is writing began thinking, or gave way to what
    /// follows: the moments as the agent timed them.
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    /// A tool call began running, at `at`.
    ToolStarted {
        tool_use_id: String,
        at: DateTime<Utc>,
        call: ToolCall,
    },
    /// A tool call returned its result. The batch it belongs to is recorded
    /// only once every call of it has returned.
    ToolDone(ToolResult),
    /// What the agent does now. A run that stopped early has recorded how
    /// first.
    Status(Status),
    /// How much of the context the history takes, as the provider last
    /// counted it: none once nothing counted is left of it.
    Context(Option<Usage>),
    /// The history was replaced by one that ends at `head`, and nothing is
    /// queued any more.
    Reset { head: Option<Uuid> },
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
    /// The history was replaced by these entries; the last is the head.
    Reset(&'a [Entry<M>]),
}
