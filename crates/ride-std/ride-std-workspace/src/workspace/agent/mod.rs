//! The turn loop, folded into the workspace that owns the history.
//!
//! These modules used to be `ride_std_agent.wasm`, reached over the bus with
//! JSON frames. Now the workspace calls them in process: the runner hands each
//! streamed event straight to the conversation's [`RuntimeHost`](crate::workspace::conversation::RuntimeHost),
//! so no event crosses a component boundary and no run state has to be routed
//! back by id. Only real cross-component calls stay on the bus — the provider
//! stream, its cancellation, and tool execution.

pub(crate) mod ai;
pub(crate) mod cancel;
pub(crate) mod compact;
pub(crate) mod runner;
pub(crate) mod types;
pub(crate) mod wire;
