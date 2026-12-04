//! The shapes a conversation is kept as: the history rows a turn writes and
//! reads, the inbox entries waiting to be taken in, the agent row on disk, and
//! the media helpers every side sniffs a file with.

pub mod engine;
pub mod status;

pub use crate::doc::engine::{Body, State};
pub use crate::doc::status::AgentRecord;
pub use crate::types_ext::Extra;

use crate::ride::std_provider::types::{ContentBlock, Role};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How long a recovery window lasts, and how many restarts within it are tried
/// before the breaker stops resuming a turn that keeps dying. The document
/// counts them; this module only names the shape of the answer.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

/// One turn waiting in an agent's inbox, in the shape the persistence module
/// keeps it and both ends speak it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub id: Uuid,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub sent_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
}
