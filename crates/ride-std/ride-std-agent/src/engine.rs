//! The turn vocabulary the agent's own queue speaks: what a turn asks for, what
//! the loop is handed, and how a boot stands over a run a dead process left
//! writing.
//!
//! The loop used to live in another wasm, so each of these shapes crossed the
//! bus as a frame. It runs in this module now, which is why they are plain
//! Rust records: a turn is a call, not a frame.

use crate::doc::Extra;
use crate::ride::std_provider::types::{
    ContentBlock, ModelConfig, Prompt, PromptDelta, ProviderConfig, ToolCall, ToolResult, ToolSpec,
    Usage,
};
use futures::future::BoxFuture;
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

impl BootMode {
    /// How to stand over a run the document says is `state`. One that is still
    /// going is counted against the breaker: resumed while the breaker allows
    /// it, settled with the breaker's reason once it does not. A document that
    /// is not busy is settled with nothing to say.
    pub(crate) async fn over(
        history: &crate::persist::History,
        state: Option<&Status>,
        id: &str,
    ) -> Self {
        let Some(state) = state.filter(|state| state.is_busy()) else {
            return Self::Settle { reason: None };
        };
        match history
            .record_recovery_attempt(chrono::Utc::now().timestamp())
            .await
        {
            Ok(true) => Self::Recover {
                was_compacting: matches!(state, Status::Compacting),
            },
            Ok(false) => Self::Settle {
                reason: Self::breaker_reason(),
            },
            Err(err) => {
                eprintln!("warning: agent {id} recovery was not counted: {err}");
                Self::Settle {
                    reason: Self::breaker_reason(),
                }
            }
        }
    }

    /// Why a run is not resumed, when the breaker is what stopped it.
    fn breaker_reason() -> Option<String> {
        Some(format!(
            "auto-recovery paused after {} restarts within {} minutes",
            crate::doc::RECOVERY_MAX_ATTEMPTS,
            crate::doc::RECOVERY_WINDOW_SECS / 60
        ))
    }
}

/// What `recover_on_boot` tells the runtime to schedule after repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    ResumeAnswering,
    ResumeCompacting,
}

pub type ResolveImage = Arc<
    dyn Fn(String) -> BoxFuture<'static, Option<crate::ride::std_provider::types::ImageSource>>
        + Send
        + Sync,
>;
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// How a summary is asked for when the run's window overflows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionConfig {
    pub instructions: String,
    pub context_window: Option<u32>,
    /// The effort a compaction asks for, chosen from what the model supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<crate::ride::std_provider::types::Effort>,
}

/// One turn, rendered: everything the loop needs to run it to its end.
pub struct RunRequest {
    pub run_id: String,
    pub agent_id: String,
    pub provider: ProviderConfig,
    pub model: ModelConfig,
    pub messages: Vec<Prompt>,
    pub tools: Vec<ToolSpec>,
    pub compaction: CompactionConfig,
    /// Whether a tool result's images are resolved for the model or replaced
    /// by the note naming their file.
    pub vision: bool,
    pub resolve: ResolveImage,
    pub place: Option<PlaceImage>,
    pub subagent: bool,
    /// Where a dispatched call's streamed output goes, when it wants one.
    pub tool_output_sink: Option<String>,
}

/// How a run ended. `Detached` leaves the document saying it is still
/// answering, so a restart resumes the run.
#[derive(Debug, Clone, PartialEq)]
pub enum RunOutcome {
    Completed(Usage),
    Cancelled,
    Detached,
    Failed(String),
}

/// A summary, what it cost, and the first non-system message kept after it
/// (`None`: nothing was kept). `kept_from` indexes the non-system prompts the
/// fold was handed, and is what a caller maps back onto its own records.
#[derive(Debug, Clone, PartialEq)]
pub struct Fold {
    pub summary: Vec<ContentBlock>,
    pub usage: Usage,
    pub kept_from: Option<usize>,
}

/// A compaction asked over a rendered history, without a system prompt: the
/// loop asks for that itself, as a run does.
#[derive(Debug, Clone)]
pub struct CompactRequest {
    /// The run asking for the fold: the key a stop names.
    pub run_id: String,
    pub agent_id: String,
    /// Whether the fold runs for a sub-agent: the instructions are asked for
    /// with it.
    pub subagent: bool,
    pub provider: ProviderConfig,
    pub model: ModelConfig,
    pub prompts: Vec<Prompt>,
    /// Fold everything, keeping no tail.
    pub whole: bool,
    /// Whether tool results wait for a reply: the tail keeps their whole round
    /// even when it outgrows the budget.
    pub answer_due: bool,
    pub tools: Vec<ToolSpec>,
    pub instructions: String,
    pub context_window: Option<u32>,
}

/// An answer the provider finished, and what this round spent.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub content: Vec<ContentBlock>,
    pub usage: Usage,
}

/// One step of a run, in the order the loop took it. No step carries a time:
/// the fold stamps the moment it writes.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    AssistantStart,
    Deltas(Vec<PromptDelta>),
    ThinkingStarted,
    ThinkingEnded,
    AssistantDone(Answer),
    ToolStart(ToolCall),
    ToolDone(ToolResult),
    Compacted(Fold),
}

pub use crate::doc::engine::{AgentError, Body, Compaction, Entry, Notice};
pub use crate::doc::status::Status;
