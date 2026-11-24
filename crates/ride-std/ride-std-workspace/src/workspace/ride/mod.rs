//! A ride: many agents together. Where it is, what its agents run on, and its
//! slash commands. It reloads what is read from disk: the config. Each agent
//! runs as its own [`AgentRuntime`], with its history, made on its first use
//! and kept until it is deleted.

mod agents;
pub(crate) mod media;
pub use ride_std_core::status::{AgentSelf, PersonaState};

/// What a portable-bundle import made. The import itself moved to
/// `ride-mod-media`; this is the wire shape the shells still read.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImportSummary {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<ImportedAgent>,
    pub media_files: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImportedAgent {
    pub id: String,
    pub name: String,
    pub agents: usize,
}

use crate::workspace::config::RideConfig;
use crate::workspace::conversation::{AgentRuntime, Settings};
use crate::workspace::error::RideError;
use crate::workspace::store::Store;
use crate::workspace::tools::{self, Offered};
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
    tools: Offered,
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
        let ride = Arc::new_cyclic(|me| {
            let host = offered(me.clone());
            Self {
                settings: Arc::new(Settings::load(config)),
                changes: broadcast::channel(CHANGES).0,
                reloads: broadcast::channel(1).0,
                store,
                tools: tools::offered(me.clone(), host),
                runtimes: Mutex::new(HashMap::new()),
                openings: Mutex::new(HashMap::new()),
                root,
                me: me.clone(),
            }
        });
        Ok(ride)
    }

    pub fn reload(&self, config: RideConfig) {
        self.settings.reload(config);
        let _ = self.reloads.send(());
    }
}
