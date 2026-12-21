//! Pure UI semantics and command projection for the client Wasm module.

pub(crate) mod markdown;
pub mod row;
pub mod slash;
pub mod slots;

pub use crate::protocol::status::{
    AgentChange, AgentInfo, CatalogResponse, PublicModel, agent_state, agent_view, listing_order,
    model_view, models_summary,
};
