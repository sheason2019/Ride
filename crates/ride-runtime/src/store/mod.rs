//! What a workspace keeps on disk: one directory per agent and per Story,
//! a JSON document for the row each one is, and JSON lines for the events
//! written about it.
//!
//! Every write replaces a file whole (through a temporary file and a rename)
//! or appends one line; every operation holds one workspace-wide lock, so a
//! reader never sees half a line and two writers never lose each other's
//! work. Reads are whole-file reads: the files are small, and the filesystem
//! is the only truth.

pub mod model;

use crate::error::RideError;
use model::agents;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::SystemTime;
use tokio::sync::Mutex;

/// Where an agent's row is kept, inside its directory.
pub const AGENT: &str = "agent.json";
/// The directory an agent's sub-agents keep their files in.
pub const SUB_AGENTS: &str = "sub-agent";
/// A Story's row, inside its directory.
pub const STORY: &str = "story.json";
/// Where an agent's persona versions are appended.
/// Where an agent's memory changes are appended.
/// Where a Narrator's cast changes are appended.

/// Where a Narrator's Story-level log entries are appended.

/// Where a Narrator's per-character log entries are appended.

/// What a listing of a directory's sub-directories was at the look it was
/// taken: the directory's own modification time is what every create, remove
/// and rename of a child moves, so a listing that still matches it still
/// holds.
struct Listing {
    modified: SystemTime,
    /// Each sub-directory, in name order, saying whether it keeps an
    /// agent's row.
    entries: Vec<(PathBuf, bool)>,
}

/// A workspace's files.
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    /// One operation at a time: a file is replaced whole or one line is
    /// added, and a read must not fall between the two.
    gate: Arc<Mutex<()>>,
    /// Held by a write whose outcome depends on every row of its kind, so
    /// two of them cannot both decide their name is free.
    names: Arc<Mutex<()>>,
    /// What each directory's sub-directories were at their last look, kept
    /// until the directory itself changed: finding where an agent lives and
    /// listing them all walk the same trees again and again, and a tree
    /// whose shape has not moved is read once, not once a level a call.
    /// Touched only under `gate`, so the writes it serializes are the ones
    /// this cache sees.
    listings: Arc<StdMutex<HashMap<PathBuf, Listing>>>,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            gate: Arc::default(),
            names: Arc::default(),
            listings: Arc::default(),
        }
    }

    /// Holds the naming decision for a write: what a caller takes before it
    /// looks for a free name, so the look and the write are one decision.
    pub async fn naming(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.names.lock().await
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory every agent's files sit under.
    pub fn agents(&self) -> PathBuf {
        self.root.join("agents")
    }

    /// Where ordinary agent `id` keeps its files: its row, its conversation,
    /// its persona and its memory.
    pub fn agent(&self, id: &str) -> PathBuf {
        self.agents().join(id)
    }

    /// Where a Story's Narrator saves keep their files.
    pub fn saves(&self, story_id: &str) -> PathBuf {
        self.story(story_id).join("saves")
    }

    /// Where Narrator `narrator_id` keeps its files: its row, its
    /// conversation, its cast and its logs, inside the Story it plays.
    pub fn save(&self, story_id: &str, narrator_id: &str) -> PathBuf {
        self.saves(story_id).join(narrator_id)
    }

    /// Where agent `id` keeps its files, whichever kind it is: under
    /// `agents/` for an ordinary agent, under the Story it plays for a
    /// Narrator save, or under the agent that delegated it, in that agent's
    /// `sub-agent/` directory.
    pub async fn agent_home(&self, id: &str) -> Result<Option<PathBuf>, RideError> {
        // The ordinary case first: the agent sits under `agents/` by its own
        // name, one stat away, where the walk below reads a listing a level.
        // Only a plain name — one path component, which is the only shape an
        // id has — is trusted to it; the walk matches whole names, so
        // anything else takes the walk and says none.
        if Self::plain(id) {
            let direct = self.agent(id);
            if tokio::fs::metadata(direct.join(AGENT)).await.is_ok() {
                return Ok(Some(direct));
            }
        }
        if let Some(home) = self.find_home(&self.agents(), id).await? {
            return Ok(Some(home));
        }
        for story in self.dirs(&self.stories()).await? {
            if let Some(home) = self.find_home(&story.join("saves"), id).await? {
                return Ok(Some(home));
            }
        }
        Ok(None)
    }

    /// Every agent row, oldest first: ordinary agents, their sub-agents, and
    /// Narrator saves with theirs.
    pub async fn agent_rows(&self) -> Result<Vec<agents::Model>, RideError> {
        let mut rows = Vec::new();
        let mut homes = self.homes_in(&self.agents()).await?;
        for story in self.dirs(&self.stories()).await? {
            homes.extend(self.homes_in(&story.join("saves")).await?);
        }
        for dir in homes {
            if let Some(row) = self.read::<agents::Model>(&dir.join(AGENT)).await? {
                rows.push(row);
            }
        }
        rows.sort_by(|left: &agents::Model, right: &agents::Model| {
            (left.created_at, &left.id).cmp(&(right.created_at, &right.id))
        });
        Ok(rows)
    }

    /// The directory agent `id` keeps its files in, under `parents` or under
    /// a `sub-agent/` directory of an agent there, all the way down.
    async fn find_home(&self, parents: &Path, id: &str) -> Result<Option<PathBuf>, RideError> {
        let mut stack = vec![parents.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for (child, home) in self.entries(&dir).await? {
                if home && child.file_name().and_then(|name| name.to_str()) == Some(id) {
                    return Ok(Some(child));
                }
                stack.push(child.join(SUB_AGENTS));
            }
        }
        Ok(None)
    }

    /// Every agent home under `parents`, each agent's sub-agents included.
    async fn homes_in(&self, parents: &Path) -> Result<Vec<PathBuf>, RideError> {
        let mut homes = Vec::new();
        let mut stack = vec![parents.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for (child, home) in self.entries(&dir).await? {
                if home {
                    homes.push(child.clone());
                }
                stack.push(child.join(SUB_AGENTS));
            }
        }
        Ok(homes)
    }

    /// Whether `id` is one ordinary path component: no separators, no `..`.
    fn plain(id: &str) -> bool {
        let mut parts = Path::new(id).components();
        matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none()
    }

    /// The directory every Story's files sit under.
    pub fn stories(&self) -> PathBuf {
        self.root.join("stories")
    }

    pub fn story(&self, id: &str) -> PathBuf {
        self.stories().join(id)
    }

    /// The document at `path`, or none when there is no file.
    pub async fn read<T: DeserializeOwned>(&self, path: &Path) -> Result<Option<T>, RideError> {
        let _gate = self.gate.lock().await;
        read_unlocked(path).await
    }

    /// Writes `value` as the document at `path`, replacing what was there.
    pub async fn write<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), RideError> {
        let _gate = self.gate.lock().await;
        write_unlocked(path, value).await
    }

    /// Changes the document at `path` in place. `None` when there is no
    /// file, which is nothing to change.
    pub async fn modify<T, R>(
        &self,
        path: &Path,
        change: impl FnOnce(&mut T) -> Result<R, RideError>,
    ) -> Result<Option<R>, RideError>
    where
        T: DeserializeOwned + Serialize,
    {
        let _gate = self.gate.lock().await;
        let Some(mut value) = read_unlocked(path).await? else {
            return Ok(None);
        };
        let result = change(&mut value)?;
        write_unlocked(path, &value).await?;
        Ok(Some(result))
    }

    /// Removes the file at `path`, if there is one.
    pub async fn remove_file(&self, path: &Path) -> Result<(), RideError> {
        let _gate = self.gate.lock().await;
        match tokio::fs::remove_file(path).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Removes the directory at `path` whole, if there is one.
    pub async fn remove_dir(&self, path: &Path) -> Result<(), RideError> {
        let _gate = self.gate.lock().await;
        match tokio::fs::remove_dir_all(path).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// The directories under `dir`, in name order.
    pub async fn dirs(&self, dir: &Path) -> Result<Vec<PathBuf>, RideError> {
        Ok(self
            .entries(dir)
            .await?
            .into_iter()
            .map(|(path, _)| path)
            .collect())
    }

    /// The directories under `dir`, in name order, each saying whether it
    /// keeps an agent's row. The listing is kept under `listings` and taken
    /// again once `dir`'s own modification time has moved — what any create,
    /// remove or rename of a child does to it — so a walk whose tree has not
    /// changed reads each level once, not once a call. Every look at the
    /// files takes the gate, and this one is no exception.
    async fn entries(&self, dir: &Path) -> Result<Vec<(PathBuf, bool)>, RideError> {
        let _gate = self.gate.lock().await;
        // A directory that is not there holds no sub-directories, and no
        // listing is kept for it: its appearing is exactly a change.
        let modified = match tokio::fs::metadata(dir).await {
            Ok(meta) => meta.modified()?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        if let Some(listing) = self
            .listings
            .lock()
            .expect("listings lock poisoned")
            .get(dir)
        {
            if listing.modified == modified {
                return Ok(listing.entries.clone());
            }
        }
        let mut readers = match tokio::fs::read_dir(dir).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut entries = Vec::new();
        while let Some(entry) = readers.next_entry().await? {
            if !entry.file_type().await?.is_dir() {
                continue;
            }
            let path = entry.path();
            let home = tokio::fs::metadata(path.join(AGENT)).await.is_ok();
            entries.push((path, home));
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        self.listings
            .lock()
            .expect("listings lock poisoned")
            .insert(
                dir.to_path_buf(),
                Listing {
                    modified,
                    entries: entries.clone(),
                },
            );
        Ok(entries)
    }
}

async fn read_unlocked<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, RideError> {
    match tokio::fs::read(path).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|err| {
            RideError::Corrupt(format!("{} is not readable: {err}", path.display()))
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

async fn write_unlocked<T: Serialize>(path: &Path, value: &T) -> Result<(), RideError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    write_bytes(path, &serde_json::to_vec_pretty(value)?).await
}

async fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), RideError> {
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    tokio::fs::write(&temp, bytes).await?;
    tokio::fs::rename(&temp, path).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_document_survives_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let path = store.agent("a1").join(AGENT);
        store
            .write(&path, &serde_json::json!({"name": "alice"}))
            .await
            .unwrap();

        let reopened = Store::new(dir.path());
        let read: serde_json::Value = reopened.read(&path).await.unwrap().unwrap();
        assert_eq!(read["name"], "alice");
        assert!(
            reopened
                .read::<serde_json::Value>(&reopened.agent("b").join(AGENT))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_listing_taken_once_still_sees_what_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let row = |id: &str, name: &str| serde_json::json!({"id": id, "name": name, "created_at": "2026-01-01T00:00:00+00:00"});
        store
            .write(&store.agent("a1").join(AGENT), &row("a1", "alice"))
            .await
            .unwrap();
        assert_eq!(store.agent_rows().await.unwrap().len(), 1);
        // A second agent, and a sub-agent under the first: both arrive after
        // the listings the first count took, and both are found anyway.
        store
            .write(&store.agent("a2").join(AGENT), &row("a2", "bob"))
            .await
            .unwrap();
        store
            .write(
                &store.agent("a1").join(SUB_AGENTS).join("s1").join(AGENT),
                &row("s1", "sid"),
            )
            .await
            .unwrap();
        assert_eq!(store.agent_rows().await.unwrap().len(), 3);
        assert_eq!(
            store.agent_home("s1").await.unwrap().unwrap(),
            store.agent("a1").join(SUB_AGENTS).join("s1")
        );
        assert!(store.agent_home("none").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_modify_writes_what_the_change_left() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let path = store.agent("a1").join(AGENT);
        store
            .write(&path, &serde_json::json!({"name": "alice", "model": null}))
            .await
            .unwrap();
        store
            .modify(&path, |value: &mut serde_json::Value| {
                value["model"] = serde_json::json!("m");
                Ok(())
            })
            .await
            .unwrap();
        let read: serde_json::Value = store.read(&path).await.unwrap().unwrap();
        assert_eq!(read["model"], "m");
    }
}
