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

pub mod config;
pub(crate) mod connection;
pub mod daemon;
mod daemon_client;

pub use cache::Cache;
pub use config::{
    DEFAULT_PORT, DaemonConfig, RidePaths, SettingsFile, daemon_url, is_loopback, local_url,
};
pub use connection::declare_machine;
pub use daemon::{Daemon, DaemonError, WorkspaceOpenInit, find_ride_std_wasm};
pub use daemon_client::{DaemonClient, StreamErrors};
pub use http::Failure;
