//! The workspace's files, as documents with typed rows. The store lives in
//! the conversation library; this re-export keeps the paths this crate
//! spells.
pub use ride_std_conversation::store::{AGENT, SUB_AGENTS, Store};

pub mod model {
    pub use ride_std_conversation::store::model::{agents, prompts};
}
