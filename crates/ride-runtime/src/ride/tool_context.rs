//! Where each agent's dispatch tools run: the machine it works on and the
//! directory there. The defaults are the daemon itself and its root; `move`
//! writes a change through to one JSON file so it survives a restart.

use crate::error::RideError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

/// The schema this code writes. A store one step older is still read: its
/// entries named a connection, which the field alias turns into the machine
/// name, and any write moves them to this schema.
const SCHEMA: u32 = 2;
const READS: std::ops::Range<u32> = 1..3;
const FILE: &str = "agent-context.json";

/// One agent's execution context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolContext {
    /// The machine this context names; none is the daemon itself. The name
    /// is a machine key — what a connection's feed declares, with the
    /// `connect_id` itself standing in when it declares none — so it
    /// survives the client process that wrote it. Older stores named a
    /// connection; `connect_id` is still read as that name.
    #[serde(default, alias = "connect_id")]
    pub machine: Option<String>,
    /// An absolute directory on that machine.
    pub cwd: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    agents: BTreeMap<String, ToolContext>,
}

/// The tool contexts, by agent, written through to `root/agent-context.json`.
#[derive(Clone)]
pub struct AgentContexts {
    path: PathBuf,
    agents: Arc<Mutex<BTreeMap<String, ToolContext>>>,
}

impl AgentContexts {
    /// Opens the store under `root`; a missing or unreadable file starts empty.
    pub async fn load(root: &std::path::Path) -> Self {
        let path = root.join(FILE);
        let agents = match tokio::fs::read(&path).await {
            Ok(bytes) => match serde_json::from_slice::<Store>(&bytes) {
                Ok(store) if READS.contains(&store.schema) => store.agents,
                Ok(_) => {
                    eprintln!("warning: {}: unsupported context schema", path.display());
                    BTreeMap::new()
                }
                Err(err) => {
                    eprintln!("warning: {}: {err}", path.display());
                    BTreeMap::new()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => {
                eprintln!("warning: {}: {err}", path.display());
                BTreeMap::new()
            }
        };
        Self {
            path,
            agents: Arc::new(Mutex::new(agents)),
        }
    }

    /// `agent_id`'s context, or the default when it has never moved.
    pub async fn get(&self, agent_id: &str, default_cwd: &str) -> ToolContext {
        self.agents
            .lock()
            .await
            .get(agent_id)
            .cloned()
            .unwrap_or_else(|| ToolContext {
                machine: None,
                cwd: default_cwd.to_string(),
            })
    }

    /// Writes `context` down for `agent_id`, and to the store on disk.
    pub async fn set(&self, agent_id: &str, context: ToolContext) -> Result<(), RideError> {
        let mut agents = self.agents.lock().await;
        agents.insert(agent_id.to_string(), context);
        self.persist(&agents).await
    }

    /// Forgets `agent_id`; a context that was never moved leaves no trace.
    pub async fn remove(&self, agent_id: &str) {
        let mut agents = self.agents.lock().await;
        if agents.remove(agent_id).is_none() {
            return;
        }
        if let Err(err) = self.persist(&agents).await {
            eprintln!("warning: {}: {err}", self.path.display());
        }
    }

    async fn persist(&self, agents: &BTreeMap<String, ToolContext>) -> Result<(), RideError> {
        let store = Store {
            schema: SCHEMA,
            agents: agents.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&store)?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&self.path, bytes).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_moved_context_is_read_back_after_a_reload() {
        let temp = tempfile::tempdir().unwrap();
        let contexts = AgentContexts::load(temp.path()).await;
        assert_eq!(
            contexts.get("a", "/root").await,
            ToolContext {
                machine: None,
                cwd: "/root".into(),
            }
        );

        contexts
            .set(
                "a",
                ToolContext {
                    machine: Some("c1".into()),
                    cwd: "/work".into(),
                },
            )
            .await
            .unwrap();
        let reloaded = AgentContexts::load(temp.path()).await;
        assert_eq!(
            reloaded.get("a", "/ignored").await,
            ToolContext {
                machine: Some("c1".into()),
                cwd: "/work".into(),
            }
        );

        reloaded.remove("a").await;
        let reloaded = AgentContexts::load(temp.path()).await;
        assert_eq!(reloaded.get("a", "/root").await.cwd, "/root");
    }

    #[tokio::test]
    async fn a_store_that_named_a_connection_is_read_as_its_machine() {
        // Schema 1 named a connection where schema 2 names a machine; the
        // alias keeps such a store readable, so a still-live connection
        // keeps serving an agent that never moved after the upgrade.
        let temp = tempfile::tempdir().unwrap();
        let old = r#"{
            "schema": 1,
            "agents": {
                "a": { "connect_id": "c1", "cwd": "/work" },
                "b": { "machine": "m2", "cwd": "/elsewhere" }
            }
        }"#;
        tokio::fs::write(temp.path().join(FILE), old).await.unwrap();
        let contexts = AgentContexts::load(temp.path()).await;
        assert_eq!(
            contexts.get("a", "/root").await,
            ToolContext {
                machine: Some("c1".into()),
                cwd: "/work".into(),
            }
        );
        assert_eq!(contexts.get("b", "/root").await.cwd, "/elsewhere");
    }
}
