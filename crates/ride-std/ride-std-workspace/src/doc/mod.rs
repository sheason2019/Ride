//! The workspace's own shapes: the history rows a turn is written and read as,
//! the inbox entries waiting to be taken in, the agent status, and the wire
//! helpers this crate serves with.
//!
//! The conversation document itself is not here any more — it lives in
//! `ride-std-persist`, and this crate asks for rows rather than holding them.

pub mod config;
pub mod engine;
pub mod error;
pub mod inbox;
pub mod media;
pub mod prompt;
pub(crate) mod rpc;
pub mod status;
pub mod store;
pub mod types_ext;
pub mod wire;

pub use crate::doc::inbox::InboxEntry;
pub use crate::doc::prompt::{Compaction, Notice, Prompt, State};
pub use crate::doc::types_ext::Extra;

/// How long a recovery window lasts, and how many restarts within it are
/// tried before the breaker stops resuming a turn that keeps dying. The
/// document counts them; this crate only names the shape of the answer.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;
