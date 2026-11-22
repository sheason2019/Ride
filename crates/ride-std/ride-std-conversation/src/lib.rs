//! The conversation documents of a ride: the Loro document, the history rows
//! it keeps, and the workspace files that surround it. Shared DTOs live in
//! `ride-std-core` and are re-exported here for the modules that already
//! spell the conversation path.
//!
//! What is here:
//!
//! * [`Conversation`] — the document itself: the history, the inbox, the
//!   tallies, the persona, and the snapshot a client's copy opens from.
//! * [`History`] — one agent's document, as its runtime holds it.
//! * [`store`] — the workspace's files (`agents/<id>/`), as documents with
//!   typed rows.
//! * [`settings`] — what the agents run on, as last read.
//! * [`frame`] — the sync frames both ends of a conversation's link speak.
//!
//! Shared DTOs (`config`, `status`, `persona`, `media` names, `RideError`) live
//! in `ride-std-core`; this crate keeps only the Loro document and the
//! workspace files that surround it.

pub mod conversation;
pub mod frame;
pub mod history;
pub mod media;
pub mod prompt;
pub mod prompts;
pub mod settings;
pub mod store;
pub mod vv;

pub use conversation::{
    Conversation, InboxEntry, InboxItem, RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS,
};
pub use frame::SyncFrame;
pub use history::{History, RecordRead};
pub use prompt::{Compaction, Notice, Prompt, Sender, SenderInfo, State};
pub use settings::Settings;
pub use store::Store;
pub use vv::{decode_vv, encode_vv};
