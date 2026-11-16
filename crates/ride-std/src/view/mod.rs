//! Pure UI semantics and command projection shared by both gateways.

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
    /// A large update begins: `update-chunk` frames follow, and `update-end`
    /// closes it. A reader that asked for chunks receives no whole `update`
    /// for it, so one big snapshot never crosses as one slow frame.
    UpdateStart,
    /// One bounded slice of a large update's bytes, base64.
    UpdateChunk { update: String },
    /// The large update is complete.
    UpdateEnd,
    /// The opening is over: what follows is only what moves. Carries the
    /// version the sender's document stands at, so the other end can send
    /// back what this one lacks.
    Ready { vv: String },
    /// The stream could not be served: the refusal the opening would have
    /// answered with, carried as a frame so the reader hears it instead of
    /// watching the stream go quiet.
    Error {
        failure: crate::platform::wire::Failure,
    },
}
