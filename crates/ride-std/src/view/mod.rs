//! Pure UI semantics and command projection shared by both gateways.

pub mod health;
pub mod row;
pub mod slash;
pub mod status;

use serde::{Deserialize, Serialize};

/// A frame either end of a conversation sends: the document's ops, and the one
/// word that says the opening is over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncFrame {
    /// One update of the conversation, as the document's own bytes, base64.
    Update { update: String },
    /// The opening is over: what follows is only what moves. Carries the
    /// version the sender's document stands at, so the other end can send
    /// back what this one lacks.
    Ready { vv: String },
}
