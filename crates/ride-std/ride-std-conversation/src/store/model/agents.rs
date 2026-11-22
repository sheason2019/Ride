//! An agent, kept in `agents/<id>/agent.json`.
//!
//! The row is shared vocabulary in `ride-std-core`; the workspace and client
//! read the same shape this store writes.
pub use ride_std_core::status::AgentRecord as Model;
