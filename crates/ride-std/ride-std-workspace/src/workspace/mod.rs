//! The control plane a ride runs: the config file, portable bundles, and the
//! gateway state its screens subscribe to. The agents themselves — rows, parent
//! links, media, conversations, the turn loop — are `ride-std-agent`'s, asked
//! for over `ride-std::agent::api`.

pub mod ride;

pub use crate::doc::config::RideConfig;
pub use crate::doc::error::RideError;
pub use ride::Ride;
