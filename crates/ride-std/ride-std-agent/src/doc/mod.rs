//! The shapes a conversation is kept as: the history rows a turn writes and
//! reads, the inbox entries waiting to be taken in, the agent row on disk, and
//! the media helpers every side sniffs a file with.

pub mod engine;
pub mod inbox;
pub mod media;
pub mod model;
pub mod prompt;
pub mod status;

pub use crate::doc::engine::{Body, State};
pub use crate::doc::inbox::InboxEntry;
pub use crate::doc::status::AgentRecord;

/// How long a recovery window lasts, and how many restarts within it are tried
/// before the breaker stops resuming a turn that keeps dying. The document
/// counts them; this module only names the shape of the answer.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

/// The extra metadata a record carries: one extension namespace's value, or a
/// sender's line.
pub type Extra = std::collections::BTreeMap<String, serde_json::Value>;
