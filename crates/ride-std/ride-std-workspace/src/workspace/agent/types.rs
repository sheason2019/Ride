//! The messages the turn loop exchanges with its caller, all in process.
//!
//! These used to be DTOs in `ride-std-core` with serde derives, because the
//! loop lived in another wasm and every field crossed as JSON. It is a module
//! of this crate now, so the types are plain Rust: no wire tags, no run ids on
//! events that go straight to a host, no serialization to disagree about.

use crate::ride::kernel::types::BusError;
use crate::workspace::engine::CompactionConfig;
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, ModelConfig, Prompt, PromptDelta, ProviderConfig, ToolCall, ToolResult, ToolSpec,
    Usage,
};

/// One turn, already rendered by the driver. There are no senders or images to
/// resolve here: the document's host is passed to [`run`](super::runner::run)
/// alongside it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentRunRequest {
    pub(crate) run_id: String,
    pub(crate) session_id: String,
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) messages: Vec<Prompt>,
    pub(crate) tools: Vec<ToolSpec>,
    pub(crate) context_window: Option<u32>,
    pub(crate) vision: bool,
    pub(crate) tool_output_sink: Option<String>,
    /// Whether this turn belongs to a sub-agent; the tool chain needs it to
    /// decide which tools a call may use (notably `report`).
    pub(crate) subagent: bool,
}

/// One step of a turn, folded into the document as it happens. Events carry
/// no run id: the loop holds the host, so there is nothing to route by id.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgentRunEvent {
    AssistantStart {
        at: chrono::DateTime<chrono::Utc>,
    },
    Delta {
        delta: PromptDelta,
    },
    Thinking {
        started_at: chrono::DateTime<chrono::Utc>,
        /// `None` while the thought is still open; `Some` when it gives way to
        /// the answer, so the draft's thinking clock closes at that moment.
        ended_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    AssistantDone {
        content: Vec<ContentBlock>,
        usage: Usage,
        thinking_started_at: Option<chrono::DateTime<chrono::Utc>>,
        thinking_ended_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    ToolStart {
        call: ToolCall,
        at: chrono::DateTime<chrono::Utc>,
    },
    ToolDone {
        result: ToolResult,
    },
}

/// How a turn ended. `NeedsCompaction` leaves the fold to the driver;
/// `Detached` keeps the document saying `answering` so a restart resumes it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgentRunOutcome {
    Completed {
        usage: Usage,
    },
    NeedsCompaction {
        usage: Usage,
        /// Whether tool results now wait for a reply: after a compaction the
        /// driver starts another run over the condensed history.
        answer_due: bool,
    },
    Cancelled,
    Detached,
    Failed {
        error: BusError,
    },
}

/// One compaction over prompts the driver already rendered exactly as a turn
/// would send them, so the provider can serve the context from its cache.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentCompactRequest {
    pub(crate) session_id: String,
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) prompts: Vec<Prompt>,
    /// How many non-system messages the summary replaces. The fast path sends
    /// everything to hit the cache; the overflow path keeps just this prefix.
    pub(crate) prefix_message_count: Option<usize>,
    pub(crate) tools: Vec<ToolSpec>,
    pub(crate) instructions: String,
    pub(crate) context_window: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgentCompactOutcome {
    Compacted {
        summary: Vec<ContentBlock>,
        usage: Usage,
    },
    Cancelled,
    Detached,
    Failed {
        error: BusError,
    },
}

/// What a turn runs with, resolved once by the driver and handed to the loop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentConfigData {
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) session: String,
    pub(crate) system_prompt: Option<String>,
    pub(crate) tool_specs: Vec<ToolSpec>,
    pub(crate) compaction: CompactionConfig,
    /// Whether the model cannot see images and a placer should turn each into
    /// the note naming its file.
    pub(crate) places_images: bool,
    pub(crate) subagent: bool,
}
