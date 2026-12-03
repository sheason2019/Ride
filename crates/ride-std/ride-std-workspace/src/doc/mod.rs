//! The in-memory conversation engine owned by the workspace module: one Loro
//! document per agent holding the history, inbox, tallies, config and
//! extension namespaces, plus the wire shapes spoken over `ride-network`.

pub mod config;
pub mod conversation;
pub mod engine;
pub mod error;
pub mod frame;
pub mod media;
pub mod prompt;
pub mod status;
pub mod store;
pub mod types_ext;
pub mod vv;
pub mod wire;

pub use crate::doc::types_ext::Extra;
pub use conversation::{Conversation, InboxEntry, RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS};
pub use frame::SyncFrame;
pub use prompt::{Compaction, Notice, Prompt, State};
pub use vv::{decode_vv, encode_vv};
