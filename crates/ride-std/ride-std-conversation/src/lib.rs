//! The in-memory conversation engine of a ride: one Loro document holding the
//! history, the inbox, the tallies and the persona, plus the sync frames both
//! ends of a conversation's link speak. No file IO and no runtime of its own —
//! the workspace owns persistence and the clock, and wire DTOs come from the
//! provider's vocabulary bindings in [`wit`].
//!
//! What is here:
//!
//! * [`Conversation`] — the document and the reads and writes over it.
//! * [`frame`] — the sync frames both ends of a conversation's link speak.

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
pub mod wit;

pub use crate::types_ext::Extra;
pub use conversation::{
    Conversation, InboxEntry, InboxItem, RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS, RowMove,
    RowTouched,
};
pub use frame::SyncFrame;
pub use prompt::{Compaction, Notice, Prompt, State};
pub use vv::{decode_vv, encode_vv};
