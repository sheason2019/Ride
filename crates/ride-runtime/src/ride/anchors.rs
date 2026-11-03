//! Where a dispatch tool runs, by name: a machine's identity and a directory
//! on it, written down once and named by every call that follows. An anchor
//! outlives the process that serves it — it names the machine, not the
//! connection — and is held against the live connections: one whose machine
//! is not online is there, and unusable, until the machine comes back or
//! someone deletes it.
//!
//! The store is the workspace's, not an agent's: an anchor set by one agent
//! is there for the next.

use crate::error::RideError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

/// The schema this code writes.
const SCHEMA: u32 = 1;
const FILE: &str = "dispatch-anchors.json";

/// One place a call may run: a machine, by the stable key its feed
/// declares, and an absolute directory on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    /// The machine key a connection's feed declares. The daemon itself is
    /// one such machine: its own client serves it like any other, so no
    /// anchor stands outside this rule.
    pub machine: String,
    /// An absolute directory on that machine.
    pub cwd: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    anchors: BTreeMap<String, Anchor>,
}

/// The anchors, by name, written through to `root/dispatch-anchors.json`.
#[derive(Clone)]
pub struct DispatchAnchors {
    path: PathBuf,
    anchors: Arc<Mutex<BTreeMap<String, Anchor>>>,
}

impl DispatchAnchors {
    /// Opens the store under `root`; a missing or unreadable file starts empty.
    pub async fn load(root: &std::path::Path) -> Self {
        let path = root.join(FILE);
        let anchors = match tokio::fs::read(&path).await {
            Ok(bytes) => match serde_json::from_slice::<Store>(&bytes) {
                Ok(store) if store.schema == SCHEMA => store.anchors,
                Ok(_) => {
                    eprintln!("warning: {}: unsupported anchor schema", path.display());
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
            anchors: Arc::new(Mutex::new(anchors)),
        }
    }

    /// Every anchor, by name.
    pub async fn list(&self) -> BTreeMap<String, Anchor> {
        self.anchors.lock().await.clone()
    }

    /// The anchor `name` names, if it is set.
    pub async fn get(&self, name: &str) -> Option<Anchor> {
        self.anchors.lock().await.get(name).cloned()
    }

    /// Sets `name` to `anchor`, and writes it down.
    pub async fn set(&self, name: &str, anchor: Anchor) -> Result<(), RideError> {
        let mut anchors = self.anchors.lock().await;
        anchors.insert(name.to_string(), anchor);
        self.persist(&anchors).await
    }

    /// Forgets `name`; an anchor that was never set is not an error.
    pub async fn remove(&self, name: &str) -> Result<(), RideError> {
        let mut anchors = self.anchors.lock().await;
        if anchors.remove(name).is_none() {
            return Ok(());
        }
        self.persist(&anchors).await
    }

    async fn persist(&self, anchors: &BTreeMap<String, Anchor>) -> Result<(), RideError> {
        let store = Store {
            schema: SCHEMA,
            anchors: anchors.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&store)?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Written beside its place and moved in: a crash leaves the old file
        // whole rather than half of a new one.
        let temp = self.path.with_extension("json.tmp");
        tokio::fs::write(&temp, bytes).await?;
        tokio::fs::rename(&temp, &self.path).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_set_anchor_is_read_back_after_a_reload() {
        let temp = tempfile::tempdir().unwrap();
        let anchors = DispatchAnchors::load(temp.path()).await;
        assert!(anchors.list().await.is_empty());
        assert_eq!(anchors.get("work").await, None);

        let work = Anchor {
            machine: "linux-x86_64-1".into(),
            cwd: "/work".into(),
        };
        anchors.set("work", work.clone()).await.unwrap();
        let reloaded = DispatchAnchors::load(temp.path()).await;
        assert_eq!(reloaded.get("work").await, Some(work));

        reloaded.remove("work").await.unwrap();
        let reloaded = DispatchAnchors::load(temp.path()).await;
        assert_eq!(reloaded.get("work").await, None);
        // Deleting what is not there is not a failure.
        reloaded.remove("work").await.unwrap();
    }
}
