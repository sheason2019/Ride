//! A ride: many agents together. Where it is, what its agents run on, and its
//! slash commands. It reloads what is read from disk: the config. Each agent
//! runs as its own [`AgentRuntime`], with its history, made on its first use
//! and kept until it is deleted.

mod agents;
mod bundle;
pub(crate) mod media;
pub use bundle::ImportSummary;
pub use ride_std_conversation::wit::ride::std_protocol::types::{AgentSelf, PersonaState};

use crate::workspace::conversation::{AgentRuntime, Settings};
use crate::workspace::store::Store;
use ride_std_conversation::config::RideConfig;
use ride_std_conversation::error::RideError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::{Mutex, broadcast};

const CHANGES: usize = 1024;

pub struct Ride {
    pub root: PathBuf,
    pub settings: Arc<Settings>,
    pub changes: broadcast::Sender<String>,
    pub reloads: broadcast::Sender<()>,
    pub(crate) store: Store,
    runtimes: Mutex<HashMap<String, Arc<AgentRuntime>>>,
    openings: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    me: Weak<Ride>,
}

impl Ride {
    pub async fn open(root: impl AsRef<Path>, config: RideConfig) -> Result<Arc<Self>, RideError> {
        let root = root.as_ref().to_path_buf();
        Self::open_at(root, config).await
    }

    async fn open_at(root: PathBuf, config: RideConfig) -> Result<Arc<Self>, RideError> {
        let store = Store::new(&root);
        let ride = Arc::new_cyclic(|me| Self {
            settings: Arc::new(Settings::load(config)),
            changes: broadcast::channel(CHANGES).0,
            reloads: broadcast::channel(1).0,
            store,
            runtimes: Mutex::new(HashMap::new()),
            openings: Mutex::new(HashMap::new()),
            root,
            me: me.clone(),
        });
        Ok(ride)
    }

    pub fn reload(&self, config: RideConfig) {
        self.settings.reload(config);
        let _ = self.reloads.send(());
    }
}
