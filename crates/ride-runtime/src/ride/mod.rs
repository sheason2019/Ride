//! A ride: many agents together. Where it is, what its agents run on, and its
//! slash commands. It reloads what is read from disk: the config and the
//! commands. Each agent runs as its own [`AgentRuntime`], with its history,
//! made on its first use and kept until it is deleted.
//!
//! [`AgentRuntime`]: crate::agent_runtime::AgentRuntime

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
mod tool_context;
pub use tool_context::{AgentContexts, ToolContext};

use crate::agent_runtime::{AgentRuntime, Settings};
use crate::config::RideConfig;
use crate::connectors::{Connectors, McpTool};
use crate::error::RideError;
use crate::slash::Slash;
use crate::store::Store;
use crate::tools::{self, Offered};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::{Mutex, broadcast};

/// How many changes a watcher may fall behind before it misses some.
const CHANGES: usize = 1024;

pub struct Ride {
    pub root: PathBuf,
    pub settings: Arc<Settings>,
    pub slash: Slash,
    /// Which agent changed: what is written about it, or what it is doing. A
    /// record joining its history is told to its own watchers only.
    pub changes: broadcast::Sender<String>,
    /// Which Story archive was published or removed.
    pub story_changes: broadcast::Sender<String>,
    /// Told each time the ride has reloaded: the models and the commands
    /// may be others now.
    pub reloads: broadcast::Sender<()>,
    /// Where the workspace's agents, Stories and their events are kept.
    pub(crate) store: Store,
    /// The tools an agent is offered.
    tools: Offered,
    /// The external connectors (MCP servers, inbox sources), supervised and
    /// followed from the config.
    connectors: Connectors,
    /// Where each agent's dispatch tools run.
    contexts: AgentContexts,
    /// The runtime of each agent used so far. Held while one is made, so each
    /// is made once.
    runtimes: Mutex<HashMap<String, Arc<AgentRuntime>>>,
    /// One at a time per agent, held while a runtime is opened or taken out:
    /// the map above is not held across that work, so a cold open makes no
    /// other agent wait, and an agent is still made once.
    openings: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// This ride, weakly: what an agent's runs resolve their images through.
    me: Weak<Ride>,
}

impl Ride {
    /// Opens the ride over a workspace directory and a config. `offered`
    /// makes from the ride the tools its agents are offered beside the
    /// built-in tools. Reading `config.json` is the host's job.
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
        let contexts = AgentContexts::load(&root).await;
        let mcp_config = config.mcp.clone();
        let sources_config = config.sources.clone();
        let ride = Arc::new_cyclic(|me| {
            let host = offered(me.clone());
            Self {
                settings: Arc::new(Settings::load(config)),
                slash: Slash::load(&root),
                changes: broadcast::channel(CHANGES).0,
                story_changes: broadcast::channel(CHANGES).0,
                reloads: broadcast::channel(1).0,
                store,
                tools: tools::offered(me.clone(), host),
                connectors: Connectors::new(root.clone(), me.clone()),
                contexts,
                runtimes: Mutex::new(HashMap::new()),
                openings: Mutex::new(HashMap::new()),
                root,
                me: me.clone(),
            }
        });
        ride.connectors.reconcile(mcp_config, sources_config);
        Ok(ride)
    }

    /// Agents run on `config` from their next loop on, and the commands are
    /// those on disk now. An agent whose model `config` no longer has is
    /// refused a loop.
    pub fn reload(&self, config: RideConfig) {
        let mcp = config.mcp.clone();
        let sources = config.sources.clone();
        self.settings.reload(config);
        self.slash.reload(&self.root);
        self.connectors.reconcile(mcp, sources);
        let _ = self.reloads.send(());
    }

    /// The MCP tools a top-level agent may be offered.
    pub(crate) fn mcp_tools(&self) -> Vec<McpTool> {
        self.connectors.mcp_tools()
    }

    /// Writes every opened conversation's buffered tail to its log: what a
    /// stop would otherwise leave waiting in the line buffer. Each write is
    /// awaited here, before the daemon's service goes away, so a restart
    /// reads what clients were already told. A cold agent has nothing to
    /// write and is not opened for the asking.
    pub async fn flush_on_stop(&self) -> Result<(), RideError> {
        let mut failed = None;
        for runtime in self.opened().await {
            if let Err(err) = runtime.flush_on_stop().await {
                failed.get_or_insert(err);
            }
        }
        match failed {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Where this workspace's agents run their dispatch tools.
    pub fn contexts(&self) -> AgentContexts {
        self.contexts.clone()
    }
}

#[cfg(test)]
impl Ride {
    /// A ride in memory, whose agents are offered the built-in tools only.
    pub(crate) async fn bare() -> Arc<Self> {
        fn none(
            _: crate::tools::Caller,
            _: tokio::sync::broadcast::Sender<crate::agent_runtime::AgentRuntimeEvent>,
        ) -> Vec<Box<dyn ride_agent::Tool>> {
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
