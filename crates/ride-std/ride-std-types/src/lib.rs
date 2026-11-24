//! The native `ride:std` bindings shared by the Ride UI shells: the WIT-derived
//! view vocabulary, the draft formatting, and the client proxy that drives the
//! `ride-std-client` bundle the same way a screen would drive a daemon.
//!
//! This crate owns everything the shells know about `ride:std`. The kernel
//! ([`ride_kernel`]) knows nothing about it — it only loads bundles from disk.

pub mod client;
pub mod std_bindings;

/// The `ride:std` view vocabulary, generated once here for every native shell.
pub mod view {
    pub use crate::std_bindings::ride::std::view::*;
}

mod draft;

pub use client::{
    ClientMeta, ConversationMove, DaemonClient, KernelClient, MAX_MEDIA_BYTES, PromptLoad,
    ReloadOutcome, ReplicaHandle, SlashAnswer, image_type, line_of, parse_slash,
};

#[cfg(test)]
mod tests {
    /// The view contract is ours, and stays a `ride:std` contract: it must not
    /// absorb kernel protocol declarations just because both are WIT.
    #[test]
    fn the_view_wit_does_not_declare_the_kernel_package() {
        let view = include_str!("../../wit/view.wit");
        assert!(view.contains("record prompt-view"));
        assert!(!view.contains("package ride:kernel"));
    }
}
