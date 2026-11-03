//! Ride: many agents together ([`Ride`]), each running as its own
//! [`AgentRuntime`]; what is written about them, the tools they carry, and the
//! slash commands that drive them. Where a tool runs is the host's. No HTTP,
//! no UI.

mod agent_runtime;
pub mod ask;
pub mod config;
mod connectors;
pub mod docs;
pub mod error;
mod ride;
pub mod say;
pub mod slash;
pub mod store;
pub mod tools;

pub use agent_runtime::{
    ActionRequest, AgentRuntime, AgentRuntimeEvent, COMMANDS, Compaction, Control, ControlAction,
    ConversationView, DelegateTask, DraftText, History, InboxEntry, InboxItem, LiveState,
    MemoryRead, NarratorDecision, NarratorDecisionQuestion, Notice, Prompt, QueuedAction, Sender,
    SenderInfo, Settings, Spent, State, ToolOutput, decisions_of, narrator_control, prompt_blocks,
};
pub use config::{RideConfig, RideConfigPatch};
pub use error::RideError;
pub use ride::logs::page_of as log_page;
pub use ride::logs::{LogEntry, LogFilter, LogKind, LogPage, LogScope, LogSource};
pub use ride::media::{
    MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, content_path, image_type, is_safe_relative, media_type,
};
pub use ride::{
    AgentSelf, Anchor, DispatchAnchors, ImportSummary, MemoryNode, PersonaState, Ride, memory_tree,
};
pub use ride_agent::{AgentError, Status};
pub use tools::ToolOutputDelta;
