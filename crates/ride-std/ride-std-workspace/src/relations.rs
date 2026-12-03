//! Who delegated to whom: `workspace/relations.json` under the bundle sandbox
//! (`/bundle/workspace/relations.json` in the guest), beside the agents' own
//! directories so one sandbox holds everything about one ride.
//!
//! A parent is not a property of an agent — it is a property of the *ride*, and
//! the workspace is the side that walks a tree when a listing or a bundle needs
//! one. So it keeps the edges here, one flat map from a child's id to its
//! parent's, written whole through a temporary file and a rename.

use crate::doc::error::RideError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

/// The name of the edges file, under the workspace's own directory.
const RELATIONS: &str = "relations.json";

/// The edge list, as it is written.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Edges {
    /// child id -> parent id.
    #[serde(default)]
    parents: BTreeMap<String, String>,
}

/// The tree a ride keeps, in memory and written through on every change.
pub struct Relations {
    path: PathBuf,
    gate: Arc<Mutex<()>>,
    held: Arc<Mutex<BTreeMap<String, String>>>,
}

impl Relations {
    /// Loads the edges under `home`. A file that will not read is refused: a
    /// tree half understood would list a sub-agent as its own top-level agent.
    pub async fn load(home: &Path) -> Result<Self, RideError> {
        let root = home.join("workspace");
        let path = root.join(RELATIONS);
        let held = match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<Edges>(&bytes)
                    .map_err(|err| {
                        RideError::Corrupt(format!("{} is not readable: {err}", path.display()))
                    })?
                    .parents
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Err(err.into()),
        };
        Ok(Self {
            path,
            gate: Arc::default(),
            held: Arc::new(Mutex::new(held)),
        })
    }

    /// The parent of `child`, if it has one.
    pub async fn parent_of(&self, child: &str) -> Option<String> {
        self.held.lock().await.get(child).cloned()
    }

    /// The children of `parent`, in id order.
    pub async fn children_of(&self, parent: &str) -> Vec<String> {
        self.held
            .lock()
            .await
            .iter()
            .filter(|(_, held)| held.as_str() == parent)
            .map(|(child, _)| child.clone())
            .collect()
    }

    /// Every edge, as a snapshot: what a listing reads once instead of once per
    /// agent.
    pub async fn edges(&self) -> BTreeMap<String, String> {
        self.held.lock().await.clone()
    }

    /// Points `child` at `parent` (or at nobody, with `None`), and writes the
    /// whole file. Nothing changes on disk unless the write lands.
    pub async fn set_parent(&self, child: &str, parent: Option<&str>) -> Result<(), RideError> {
        let _gate = self.gate.lock().await;
        let mut held = self.held.lock().await.clone();
        match parent {
            Some(parent) => {
                held.insert(child.to_string(), parent.to_string());
            }
            None => {
                held.remove(child);
            }
        }
        write(&self.path, &held).await?;
        *self.held.lock().await = held;
        Ok(())
    }

    /// Drops every edge below `root`, and `root`'s own edge: what deleting a
    /// top-level agent takes with it. Answers the ids the file named, `root`
    /// last.
    pub async fn take_subtree(&self, root: &str) -> Result<Vec<String>, RideError> {
        let _gate = self.gate.lock().await;
        let mut held = self.held.lock().await.clone();
        let mut taken = Vec::new();
        let mut frontier = vec![root.to_string()];
        while let Some(parent) = frontier.pop() {
            let children: Vec<String> = held
                .iter()
                .filter(|(_, held)| held.as_str() == parent)
                .map(|(child, _)| child.clone())
                .collect();
            for child in children {
                held.remove(&child);
                taken.push(child.clone());
                frontier.push(child);
            }
        }
        let had_root = held.remove(root).is_some();
        if !taken.is_empty() || had_root {
            write(&self.path, &held).await?;
            *self.held.lock().await = held;
        }
        taken.reverse();
        taken.push(root.to_string());
        Ok(taken)
    }
}

/// Replaces the file whole: a temporary name beside it, then a rename, so a
/// crash leaves either the old tree or the new one.
async fn write(path: &Path, parents: &BTreeMap<String, String>) -> Result<(), RideError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_vec_pretty(&Edges {
        parents: parents.clone(),
    })?;
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temp, body)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}
