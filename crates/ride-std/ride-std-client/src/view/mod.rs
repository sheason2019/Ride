//! Pure UI semantics and command projection for the client Wasm module.

pub(crate) mod markdown;
pub mod row;
pub mod slash;

pub use crate::protocol::status::{
    AgentChange, AgentInfo, CreateAgent, ModelEntry, agent_state, agent_view, listing_order,
    model_view,
};
pub use crate::protocol::wire::SyncFrame;
