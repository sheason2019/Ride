//! A ride: many agents together. Where it is, what its agents run on, and its
//! slash commands. It reloads what is read from disk: the config. Each agent
//! runs as its own [`AgentRuntime`], with its history, made on its first use
//! and kept until it is deleted.

mod agents;
mod bundle;
pub(crate) mod characters;
pub mod logs;
pub(crate) mod media;
pub(crate) mod narrators;
pub(crate) mod self_state;
pub use bundle::ImportSummary;
pub use self_state::{AgentSelf, MemoryNode, PersonaState, memory_tree};
pub(crate) mod stories;

use crate::runtime::agent_runtime::{AgentRuntime, Settings};
use crate::runtime::config::RideConfig;
use crate::runtime::connectors::Connectors;
use crate::runtime::error::RideError;
use crate::runtime::store::Store;
use crate::runtime::tools::{self, Offered};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::{Mutex, broadcast};

const CHANGES: usize = 1024;

pub struct Ride {
    pub root: PathBuf,
    pub settings: Arc<Settings>,
    pub changes: broadcast::Sender<String>,
    pub story_changes: broadcast::Sender<String>,
    pub reloads: broadcast::Sender<()>,
    pub(crate) store: Store,
    tools: Offered,
    connectors: Connectors,
    runtimes: Mutex<HashMap<String, Arc<AgentRuntime>>>,
    openings: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    me: Weak<Ride>,
}

impl Ride {
    pub async fn open(
        root: impl AsRef<Path>,
        config: RideConfig,
        offered: impl FnOnce(Weak<Ride>) -> Offered,
    ) -> Result<Arc<Self>, RideError> {
        let root = root.as_ref().to_path_buf();
        Self::open_at(root, config, offered).await
    }

    async fn open_at(
        root: PathBuf,
        config: RideConfig,
        offered: impl FnOnce(Weak<Ride>) -> Offered,
    ) -> Result<Arc<Self>, RideError> {
        let store = Store::new(&root);
        let sources_config = config.sources.clone();
        crate::ai::set_providers(config.provider_endpoints());
        let ride = Arc::new_cyclic(|me| {
            let host = offered(me.clone());
            Self {
                settings: Arc::new(Settings::load(config)),
                changes: broadcast::channel(CHANGES).0,
                story_changes: broadcast::channel(CHANGES).0,
                reloads: broadcast::channel(1).0,
                store,
                tools: tools::offered(me.clone(), host),
                connectors: Connectors::new(root.clone(), me.clone()),
                runtimes: Mutex::new(HashMap::new()),
                openings: Mutex::new(HashMap::new()),
                root,
                me: me.clone(),
            }
        });
        ride.connectors.reconcile(sources_config);
        Ok(ride)
    }

    pub fn reload(&self, config: RideConfig) {
        let sources = config.sources.clone();
        crate::ai::set_providers(config.provider_endpoints());
        self.settings.reload(config);
        self.connectors.reconcile(sources);
        let _ = self.reloads.send(());
    }
}

#[cfg(test)]
impl Ride {
    pub(crate) async fn bare() -> Arc<Self> {
        fn none(
            _: crate::runtime::tools::Caller,
            _: crate::runtime::agent_runtime::History,
        ) -> Vec<Box<dyn crate::agent::Tool>> {
            Vec::new()
        }
        Self::open_at(
            std::env::temp_dir().join(format!("ride-bare-{}", uuid::Uuid::new_v4())),
            Default::default(),
            |_| Arc::new(none),
        )
        .await
        .unwrap()
    }
}
