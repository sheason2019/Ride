//! Ride: many agents together ([`Ride`]), each running as its own
//! [`AgentRuntime`]; what is written about them, the tools they carry, and the
//! slash commands that drive them. Where a tool runs is the host's. No HTTP,
//! no UI.

pub mod config;
pub mod conversation;
pub mod docs;
pub mod engine;
pub mod error;
pub mod ride;
pub mod store;
pub mod tools;

pub use config::{RideConfig, RideConfigPatch};
pub use conversation::{
    AgentRuntime, AgentRuntimeEvent, Compaction, Conversation, History, InboxEntry, InboxItem,
    MemoryRead, Notice, Prompt, Sender, SenderInfo, Settings, Spent, State, prompt_blocks,
};
pub use engine::{AgentError, Status};
pub use error::RideError;
pub use ride::media::{
    MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, content_path, image_type, is_safe_relative, media_type,
};
pub use ride::{AgentSelf, ImportSummary, MemoryNode, PersonaState, Ride, memory_tree};
pub use tools::ToolOutputDelta;
