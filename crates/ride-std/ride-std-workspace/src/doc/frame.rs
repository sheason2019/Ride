//! Conversation link sync frames emitted and received by the workspace gateway.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncFrame {
    Update {
        update: String,
    },
    UpdateStart {
        id: String,
        total: usize,
    },
    UpdateChunk {
        id: String,
        offset: usize,
        update: String,
    },
    UpdateEnd {
        id: String,
    },
    UpdateAck {
        id: String,
        offset: usize,
    },
    Ready {
        vv: String,
    },
    Error {
        failure: crate::doc::wire::Failure,
    },
}
