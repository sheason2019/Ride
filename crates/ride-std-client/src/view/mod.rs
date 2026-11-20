//! Pure UI semantics and command projection shared by both gateways.
//!
//! The frame both ends of a conversation's link speak lives in the
//! conversation crate, where the document it carries does: a second copy of
//! the wire's shape here would be the copy that drifts from the daemon's.

pub mod row;
pub mod slash;
pub mod status;

pub use ride_std_conversation::frame::SyncFrame;
