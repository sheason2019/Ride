//! The in-memory conversation engine of a ride: one Loro document holding the
//! history, the inbox, the tallies and the persona, plus the sync frames both
//! ends of a conversation's link speak. No file IO and no runtime of its own —
//! the workspace owns persistence and the clock, and shared DTOs live in
//! `ride-std-core`.
//!
//! What is here:
//!
//! * [`Conversation`] — the document and the reads and writes over it.
//! * [`frame`] — the sync frames both ends of a conversation's link speak.

pub mod conversation;
pub mod frame;
pub mod prompt;
pub mod store;
pub mod vv;

pub use conversation::{
    Conversation, InboxEntry, InboxItem, RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS,
};
pub use frame::SyncFrame;
pub use prompt::{Compaction, Notice, Prompt, State};
pub use ride_std_core::types::Extra;
pub use vv::{decode_vv, encode_vv};
