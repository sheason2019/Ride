//! Pure UI semantics and command projection shared by both gateways.
//!
//! The frame both ends of a conversation's link speak lives in the
//! conversation crate, where the document it carries does: a second copy of
//! the wire's shape here would be the copy that drifts from the daemon's.

pub(crate) mod markdown;
pub mod row;
pub mod slash;

pub use ride_std_conversation::frame::SyncFrame;
pub use ride_std_conversation::status::{
    AgentChange, AgentInfo, CreateAgent, ListChange, ModelEntry, apply_list_change, listing_order,
};
// The projections a screen reads are computed in `ride-std-conversation`
// (`impl_view_projections!`); this only places them into the generated view
// records.
ride_std_conversation::impl_view_projections!(crate);
