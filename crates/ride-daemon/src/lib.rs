//! The ride daemon. Its two ends are the same crate and speak the same shapes,
//! so it is cut by domain, not by end: each domain module holds its routes,
//! its handlers and its client side by side. [`Daemon`] assembles the serving
//! ends, [`DaemonClient`] the dialing ends; [`http`] is the plumbing both
//! share.

pub mod agents;
pub mod bundles;
pub mod cache;
pub mod commands;
pub mod credential;
pub mod health;
pub mod http;
pub mod media;
pub mod narrators;
pub mod prompts;
pub mod stories;
pub mod tools;
pub mod view;

mod config;
mod connection;

/// Says what the platform's own API calls this machine; see
/// [`connection`] for what a declared identifier is.
pub use connection::declare_machine;
mod daemon;
mod daemon_client;

pub use cache::Cache;
pub use config::{
    DEFAULT_PORT, DaemonConfig, RidePaths, SettingsFile, daemon_url, is_loopback, local_url,
};
pub use daemon::Daemon;
pub use daemon_client::{DaemonClient, StreamErrors};
pub use http::Failure;
