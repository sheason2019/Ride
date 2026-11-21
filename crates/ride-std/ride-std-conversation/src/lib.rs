//! The conversation documents of a ride: the store an agent's files live
//! in, the history rows a conversation keeps, and the Loro document they
//! are. One crate, no wire — every module of the split reads these shapes,
//! and the ones that keep them run where the workspace runs.
//!
//! What is here:
//!
//! * [`Conversation`] — the document itself: the history, the inbox, the
//!   tallies, the persona, and the snapshot a client's copy opens from.
//! * [`History`] — one agent's document, as its runtime holds it.
//! * [`store`] — the workspace's files (`agents/<id>/`), as documents with
//!   typed rows.
//! * [`config`] — `config.json`: the providers a workspace may call.
//! * [`settings`] — what the agents run on, as last read.
//! * [`frame`] — the sync frames both ends of a conversation's link speak.
//! * [`status`] — an agent as a listing draws it.

pub mod config;
pub mod conversation;
pub mod error;
pub mod frame;
pub mod history;
pub mod media;
pub mod persona;
pub mod prompt;
pub mod prompts;
pub mod settings;
pub mod status;
pub mod store;
pub mod vv;

pub use config::{RideConfig, RideConfigPatch};
pub use conversation::{
    Conversation, InboxEntry, InboxItem, RECOVERY_MAX_ATTEMPTS, RECOVERY_WINDOW_SECS,
};
pub use error::RideError;
pub use frame::SyncFrame;
pub use history::{History, RecordRead, Spent};
pub use media::{
    MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, content_path, image_type, is_safe_relative, media_type,
};
pub use persona::PersonaState;
pub use prompt::{Compaction, Notice, Prompt, Sender, SenderInfo, State};
pub use settings::Settings;
pub use status::{AgentChange, AgentInfo, CreateAgent, ModelEntry};
pub use store::Store;
pub use vv::{decode_vv, encode_vv};
