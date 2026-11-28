//! Ride: many agents together ([`Ride`]), each running as its own
//! [`AgentRuntime`]; what is written about them, the tools they carry, and the
//! slash commands that drive them. Where a tool runs is the host's. No HTTP,
//! no UI.

pub mod conversation;
pub mod engine;
pub mod ride;
pub mod store;
pub(crate) mod tools;

pub use conversation::{
    AgentRuntime, AgentRuntimeEvent, Compaction, Conversation, History, InboxEntry, InboxItem,
    Notice, Prompt, Settings, Spent, State,
};
pub use engine::{AgentError, Status};
pub use ride::{AgentSelf, ImportSummary, PersonaState, Ride};
pub use ride_std_conversation::config::{RideConfig, RideConfigPatch};
pub use ride_std_conversation::error::RideError;
pub use ride_std_conversation::media::{
    MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, content_path, image_type, is_safe_relative, media_type,
};
