//! The workspace's own shapes: the config file it owns, the error vocabulary
//! its gateway answers with, and the wire helpers it serves responses through.
//!
//! What is *not* here any more: the conversation rows, the inbox entries, the
//! agent status the gateway serves. Those live in `ride-std-agent`, which owns
//! the documents they come from.

pub mod config;
pub mod error;
pub mod status;
pub mod wire;

pub use crate::doc::status::{Spent, Status};

/// The extra metadata a record carries: one extension namespace's value, or a
/// sender's line.
pub type Extra = std::collections::BTreeMap<String, serde_json::Value>;
