//! The control plane a ride runs: the config file it owns, the tree of who
//! delegated to whom, and the gateway state its screens subscribe to.
//!
//! What it does not own is any agent: rows, media and conversations are
//! `ride-std-agent`'s, asked for over `ride-std::agent::api`. This type is the
//! small part that is about the *ride*.

pub mod bundle;

use crate::doc::config::RideConfig;
use crate::doc::error::RideError;
use std::path::Path;
use std::sync::{Arc, RwLock};
use tokio::sync::broadcast;

const CHANGES: usize = 1024;

pub struct Ride {
    config: RwLock<Arc<RideConfig>>,
    /// The agent ids that moved, for the listing's screens. An id here is a
    /// question ("re-read this row"), never the row itself.
    pub changes: broadcast::Sender<String>,
    pub reloads: broadcast::Sender<()>,
    pub relations: Arc<crate::relations::Relations>,
}

impl Ride {
    /// Opens the control plane at `root`, with the config the disk holds and the
    /// tree beside it.
    pub fn open(root: impl AsRef<Path>, config: RideConfig) -> Result<Arc<Self>, RideError> {
        // `root` is the bundle sandbox (`/bundle` inside the guest): the tree of
        // who delegated to whom sits beside the agents' own directories, which
        // is where every integration test puts its fixtures too.
        let relations = crate::relations::Relations::load(root.as_ref())?;
        Ok(Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
            changes: broadcast::channel(CHANGES).0,
            reloads: broadcast::channel(1).0,
            relations: Arc::new(relations),
        }))
    }

    pub fn config(&self) -> Arc<RideConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }

    /// Replaces the config whole. The agent module is told the new provider
    /// table on the same channel every other write uses, and the model listing
    /// re-subscribes.
    pub async fn reload(&self, config: RideConfig) -> Result<(), RideError> {
        let providers = serde_json::to_value(&config.providers)?;
        crate::agent_api::set_providers(providers).await?;
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
        let _ = self.reloads.send(());
        Ok(())
    }
}
