//! The shapes a workspace's files hold: an agent, a self-state event, and a
//! conversation record.
//!
//! They are the conversation crate's, defined once: the daemon writes those
//! files and the client reads the same rows, so a second copy here would be
//! the copy that drifts from what is on disk.
pub use ride_std_conversation::store::model::{agents, prompts};
