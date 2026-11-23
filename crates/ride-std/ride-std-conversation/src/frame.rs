//! The frame either end of a conversation's link sends: the document's ops
//! and the words that open and close it. Both gateways speak it — the
//! workspace that serves the document, and the client that reads it.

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
    ///
    /// `id` names the bytes this update is made of — the document's version at
    /// the export — and `total` is how many there are. Together they are what
    /// a reader that lost the link mid-update resumes against: it asks for the
    /// same `id` from the byte it already holds, and a sender that can no
    /// longer produce those bytes names a new `id` instead of letting the
    /// reader stitch two different documents together.
    UpdateStart { id: String, total: usize },
    /// One bounded slice of a large update's bytes, base64, and the byte it
    /// starts at. The offset is what makes a slice placeable: an update that
    /// arrives out of order, or twice, is refused rather than appended.
    UpdateChunk {
        id: String,
        offset: usize,
        update: String,
    },
    /// The large update named `id` is complete.
    UpdateEnd { id: String },
    /// Confirms the reader has assembled `id` up to `offset` bytes, freeing
    /// the sender's sliding window to emit further chunks.
    UpdateAck { id: String, offset: usize },
    /// The opening is over: what follows is only what moves. Carries the
    /// version the sender's document stands at, so the other end can send
    /// back what this one lacks.
    Ready { vv: String },
    /// The stream could not be served: the refusal the opening would have
    /// answered with, carried as a frame so the reader hears it instead of
    /// watching the stream go quiet.
    Error {
        failure: ride_std_core::wire::Failure,
    },
}
