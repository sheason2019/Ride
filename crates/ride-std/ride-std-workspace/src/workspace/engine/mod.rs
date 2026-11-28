//! The agent engine's contracts, as the workspace spells them. The shared
//! row vocabulary used to stay in the shared core; the types this crate owns
//! live here, apart from the loop that runs them.

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use ride_std_conversation::types_ext::Extra;
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, ImageSource, Usage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// A turn asked of an agent, as it queues.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Ask {
    Prompt(Vec<ContentBlock>, Extra),
    Compaction,
    /// Resumes an interrupted turn after a daemon restart, over the history a
    /// boot repaired: the run the document was cut off in goes on where it
    /// stopped.
    Resume,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    pub id: Uuid,
    pub ask: Ask,
    pub from_inbox: bool,
    /// A notice about work done elsewhere: it queues like any turn but never
    /// wakes an agent the user stopped.
    #[serde(default)]
    pub notification: bool,
}
/// What a run tells the world as it goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Event {
    TookIn(Uuid),
    Delta(ride_std_conversation::wit::ride::std_protocol::types::PromptDelta),
    Recorded,
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    Status(Status),
    Context(Option<Usage>),
    /// The agent module tore down with the process: the live run ended, and
    /// the document keeps saying whatever it said as it stood.
    Detached,
}
/// How a conversation's agent boots over the history on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootMode {
    /// A reader or hot-swap rebuild: leave any writing record untouched.
    ReadOnly,
    /// Cut off without resuming, and why: a document that was not busy says
    /// nothing, and one the breaker stopped says what stopped it, so a
    /// person reads the reason where the turn ended.
    Settle { reason: Option<String> },
    /// Repair interrupted records and report what action should resume.
    Recover { was_compacting: bool },
}
/// What `recover_on_boot` tells the workspace to schedule after repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    ResumeAnswering,
    ResumeCompacting,
}
/// A change to the history, as it happens: appended after a row, or a row
/// rewritten in place.
pub enum Change<'a> {
    Appended {
        entry: &'a Entry,
        after: Option<Uuid>,
    },
    Rewritten(&'a Entry),
}

impl Clone for Change<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Copy for Change<'_> {}
pub type ResolveImage =
    Arc<dyn Fn(String) -> BoxFuture<'static, Option<ImageSource>> + Send + Sync>;
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionConfig {
    pub instructions: String,
    pub context_window: Option<u32>,
    /// The effort a compaction asks for, chosen from what the model supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ride_std_conversation::wit::ride::std_protocol::types::Effort>,
}

pub use ride_std_conversation::engine::{
    AgentError, Body, Compaction, Entry, Notice, State, any_read, interrupted,
    interrupted_preserving_output, last_prompt, owed, owed_after_tool_results, render,
};
pub use ride_std_conversation::wit::ride::std_protocol::types::Status;
