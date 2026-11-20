//! The listing shapes a client reads: the row a screen draws, and the shared
//! records behind it.
//!
//! Everything above the row itself — the model list, the context tallies, the
//! change kinds, and the create record — is the conversation crate's, defined
//! once for the daemon and the client both. A second copy here would be the
//! copy that drifts from the one the daemon writes.
pub use ride_std_conversation::status::{
    AgentChange, AgentInfo, CreateAgent, ListChange, ModelEntry, apply_list_change, listing_order,
};
// The three projections a screen reads — an agent's row, its state, a model's
// row — are computed in the conversation crate and only *placed* into this
// module's generated records here.
ride_std_conversation::impl_view_projections!(crate);
