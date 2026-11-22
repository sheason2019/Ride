//! What a history row holds, and who sent it. The whole of it lives in the
//! conversation library; this re-export keeps the paths this crate spells.
pub use ride_std_conversation::prompt::{SenderInfo, compacts, entries, record};
