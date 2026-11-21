//! What a listing or a profile draws, and the sync frames both ends of a
//! conversation's link speak. The data models are the conversation
//! library's; the projections spell them as the WIT view names them.

pub use ride_std_conversation::frame::SyncFrame;
pub use ride_std_conversation::status::{AgentChange, AgentInfo, CreateAgent, ModelEntry};

// The three projections a screen reads — an agent's row, its state, a model's
// row — are computed in the conversation crate and only *placed* into this
// module's generated records here.
ride_std_conversation::impl_view_projections!(crate);
