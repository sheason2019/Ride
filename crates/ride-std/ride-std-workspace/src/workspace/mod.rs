//! The ride: the config it owns, the tree of who delegated to whom, and the
//! gateway state its screens subscribe to. The agents themselves — rows, media,
//! conversations, the turn loop — are `ride-std-agent`'s, asked for over
//! `ride-std::agent::api`.

pub mod ride;
pub(crate) mod tools;

pub use crate::doc::config::RideConfig;
pub use crate::doc::error::RideError;
pub use ride::Ride;
