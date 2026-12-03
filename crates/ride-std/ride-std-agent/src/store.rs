//! What an agent keeps on disk: its own `agents/<id>/` directory, holding the
//! row (`agent.json`), the conversation beside it, and its media.
//!
//! Every write replaces a file whole (through a temporary file and a rename),
//! every operation holds one module-wide lock, so a reader never sees half a
//! document and two writers never lose each other's work. Reads are whole-file
//! reads: the files are small, and the filesystem is the only truth.

use crate::doc::status::AgentRecord as Model;
use chrono::Utc;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Where an agent's row is kept, inside its directory.
pub const AGENT: &str = "agent.json";
/// The name of the directory an owner keeps its media in.
pub const MEDIA: &str = "media";

/// The refusal vocabulary this module answers a gateway with. The gateway
/// switches on the code to pick an HTTP status, so the word a failure is named
/// by travels with it.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Agent(#[from] crate::doc::engine::AgentError),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid stored json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("corrupt store: {0}")]
    Corrupt(String),

    #[error("agent `{id}` not found")]
    UnknownAgent { id: String },

    #[error("agent name `{name}` is already taken")]
    AgentNameTaken { name: String },

    #[error("model `{model}` is not in the workspace's config.json")]
    UnknownModel { model: String },

    #[error("agent `{id}` has no model")]
    NoModel { id: String },

    /// A refusal the persistence module gave, kept with the code it came with:
    /// a caller switches on that code, so the vocabulary crosses the bus
    /// instead of being flattened here.
    #[error("{message}")]
    Persist { code: String, message: String },

    #[error("usage: {usage}")]
    Usage { usage: String },

    #[error("bus: {0}")]
    Bus(String),
}

/// A workspace's agents, on disk.
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    /// One operation at a time: a file is replaced whole, and a read must not
    /// fall inside the replacement.
    gate: Arc<Mutex<()>>,
    /// Held by a write whose outcome depends on every row of its kind, so two
    /// of them cannot both decide their name is free.
    names: Arc<Mutex<()>>,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            gate: Arc::default(),
            names: Arc::default(),
        }
    }

    /// Holds the naming decision for a write: what a caller takes before it
    /// looks for a free name, so the look and the write are one decision.
    pub async fn naming(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.names.lock().await
    }

    /// The directory every agent's files sit under.
    pub fn agents(&self) -> PathBuf {
        self.root.join("agents")
    }

    /// Where agent `id` keeps its files: one flat directory per agent, however
    /// deep the family it belongs to runs. Who a sub-agent's parent is lives in
    /// the workspace's `relations.json`, not in the layout.
    pub fn agent(&self, id: &str) -> PathBuf {
        self.agents().join(id)
    }

    /// Where agent `id` keeps its files, when its row is there. Only a plain
    /// path component is accepted, which is the only shape an id has.
    pub fn agent_home(&self, id: &str) -> Option<PathBuf> {
        if !plain(id) {
            return None;
        }
        let home = self.agent(id);
        std::fs::metadata(home.join(AGENT)).ok().map(|_| home)
    }

    /// Every agent row, oldest first.
    pub async fn agent_rows(&self) -> Result<Vec<Model>, StoreError> {
        let root = self.agents();
        let _gate = self.gate.lock().await;
        let readers = match std::fs::read_dir(&root) {
            Ok(readers) => readers,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut rows = Vec::new();
        for entry in readers {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if let Some(row) = read_unlocked::<Model>(&entry.path().join(AGENT)).await? {
                rows.push(row);
            }
        }
        rows.sort_by(|left: &Model, right: &Model| {
            (left.created_at, &left.id).cmp(&(right.created_at, &right.id))
        });
        Ok(rows)
    }

    /// The document at `path`, or none when there is no file.
    pub async fn read<T: DeserializeOwned>(&self, path: &Path) -> Result<Option<T>, StoreError> {
        let _gate = self.gate.lock().await;
        read_unlocked(path).await
    }

    /// Writes `value` as the document at `path`, replacing what was there.
    pub async fn write<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), StoreError> {
        let _gate = self.gate.lock().await;
        write_unlocked(path, value).await
    }

    /// Changes the document at `path` in place. `None` when there is no file,
    /// which is nothing to change.
    pub async fn modify<T, R>(
        &self,
        path: &Path,
        change: impl FnOnce(&mut T) -> Result<R, StoreError>,
    ) -> Result<Option<R>, StoreError>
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

    pub async fn remove_dir(&self, path: &Path) -> Result<(), StoreError> {
        let _gate = self.gate.lock().await;
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

/// Whether `id` is one ordinary path component: no separators, no `..`.
pub fn plain(id: &str) -> bool {
    let mut parts = Path::new(id).components();
    matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none()
}

async fn read_unlocked<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, StoreError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|err| {
            StoreError::Corrupt(format!("{} is not readable: {err}", path.display()))
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

async fn write_unlocked<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_bytes(path, &serde_json::to_vec_pretty(value)?).await
}

async fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

/// One row plus its home: what a create answered and a listing walks.
pub(crate) async fn record_at(store: &Store, home: &Path) -> Result<Model, StoreError> {
    store
        .read(&home.join(AGENT))
        .await?
        .ok_or_else(|| StoreError::UnknownAgent {
            id: home
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
}

/// A fresh row for `name`, with the id and the creation moment a create makes.
pub(crate) fn new_record(
    name: &str,
    model: Option<String>,
    effort: Option<String>,
    media_owner: Option<String>,
    subagent: bool,
) -> Model {
    Model {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_string(),
        model,
        effort,
        created_at: Utc::now().fixed_offset(),
        description: None,
        avatar: None,
        media_owner,
        subagent,
        cached_spent: Default::default(),
        last_active_at: None,
    }
}
