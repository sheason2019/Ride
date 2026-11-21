//! Where a daemon on this machine can be reached: the port it prefers, the
//! loopback check, and the home a daemon keeps. The whole of it is the core
//! library's — both modules of the split need the same answers, and a second
//! copy of "which URL is this machine" is exactly the copy that drifts — so
//! this re-export keeps every path this crate spells.
pub use ride_std_core::paths::*;
