//! The control plane a ride runs: the config file it owns and the gateway
//! state its screens subscribe to.
//!
//! What it does not own is any agent: rows, family links, media and
//! conversations are `ride-std-agent`'s, asked for over `ride-std::agent::api`.
//! This type is the small part that is about the *ride*.

pub mod bundle;

use crate::doc::config::RideConfig;
use crate::doc::error::RideError;
use std::sync::{Arc, RwLock};
use tokio::sync::broadcast;

const CHANGES: usize = 1024;

pub struct Ride {
    config: RwLock<Arc<RideConfig>>,
    /// The agent ids that moved, for the listing's screens. An id here is a
    /// question ("re-read this row"), never the row itself.
    pub changes: broadcast::Sender<String>,
    pub reloads: broadcast::Sender<()>,
}

impl Ride {
    /// Opens the control plane with the config loaded from disk.
    pub fn open(config: RideConfig) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
            changes: broadcast::channel(CHANGES).0,
            reloads: broadcast::channel(1).0,
        })
    }

    pub fn config(&self) -> Arc<RideConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }

    /// Replaces the config whole. The agent module is told the new provider
    /// table on the same channel every other write uses, and the model listing
    /// re-subscribes.
    pub async fn reload(&self, config: RideConfig) -> Result<(), RideError> {
        let providers = serde_json::to_string(&config.providers)?;
        crate::agent_api::set_providers(providers).await?;
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
        let _ = self.reloads.send(());
        Ok(())
    }
}
