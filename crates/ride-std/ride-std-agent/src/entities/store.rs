//! Agent metadata rows stored flat under `/bundle/agents/<id>/agent.json`.

use super::error::AgentError;
use crate::ride::std_agent::events::{Spent, Status};
use crate::ride::std_provider::types::Usage;
use chrono::{DateTime, FixedOffset, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

pub const AGENT: &str = "agent.json";
pub const MEDIA: &str = "media";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_owner: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subagent: bool,
    #[serde(default)]
    pub cached_spent: Spent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
}

impl AgentRecord {
    pub fn media_owner(&self) -> &str {
        self.media_owner.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentView {
    pub meta: AgentRecord,
    pub status: Status,
    pub seen_at: DateTime<Utc>,
    pub spent: Spent,
    pub context: Option<Usage>,
    pub is_open: bool,
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    gate: Arc<Mutex<()>>,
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

    pub async fn naming(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.names.lock().await
    }

    pub fn agents(&self) -> PathBuf {
        self.root.join("agents")
    }

    pub fn agent(&self, id: &str) -> PathBuf {
        self.agents().join(id)
    }

    pub fn agent_home(&self, id: &str) -> Option<PathBuf> {
        if !plain(id) {
            return None;
        }
        let home = self.agent(id);
        std::fs::metadata(home.join(AGENT)).ok().map(|_| home)
    }

    pub async fn agent_rows(&self) -> Result<Vec<AgentRecord>, AgentError> {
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
            if let Some(row) = read_unlocked::<AgentRecord>(&entry.path().join(AGENT))? {
                rows.push(row);
            }
        }
        rows.sort_by(|left, right| (left.created_at, &left.id).cmp(&(right.created_at, &right.id)));
        Ok(rows)
    }

    pub async fn read<T: DeserializeOwned>(&self, path: &Path) -> Result<Option<T>, AgentError> {
        let _gate = self.gate.lock().await;
        read_unlocked(path)
    }

    pub async fn write<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), AgentError> {
        let _gate = self.gate.lock().await;
        write_unlocked(path, value)
    }

    pub async fn modify<T, R>(
        &self,
        path: &Path,
        change: impl FnOnce(&mut T) -> Result<R, AgentError>,
    ) -> Result<Option<R>, AgentError>
    where
        T: DeserializeOwned + Serialize,
    {
        let _gate = self.gate.lock().await;
        let Some(mut value) = read_unlocked(path)? else {
            return Ok(None);
        };
        let result = change(&mut value)?;
        write_unlocked(path, &value)?;
        Ok(Some(result))
    }

    pub async fn remove_dir(&self, path: &Path) -> Result<(), AgentError> {
        let _gate = self.gate.lock().await;
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

pub fn plain(id: &str) -> bool {
    let mut parts = Path::new(id).components();
    matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none()
}

pub(crate) fn unknown_agent(id: &str) -> AgentError {
    AgentError::agent("unknown_agent", format!("agent `{id}` not found"), 404)
}

fn read_unlocked<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, AgentError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|err| {
            AgentError::agent(
                "corrupt",
                format!("{} is not readable: {err}", path.display()),
                500,
            )
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn write_unlocked<T: Serialize>(path: &Path, value: &T) -> Result<(), AgentError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

pub(crate) async fn record_at(store: &Store, home: &Path) -> Result<AgentRecord, AgentError> {
    store.read(&home.join(AGENT)).await?.ok_or_else(|| {
        let id = home
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        unknown_agent(&id)
    })
}

pub(crate) fn new_record(
    name: &str,
    model: Option<String>,
    effort: Option<String>,
    parent_id: Option<String>,
    media_owner: Option<String>,
    subagent: bool,
) -> AgentRecord {
    AgentRecord {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_string(),
        model,
        effort,
        created_at: Utc::now().fixed_offset(),
        parent_id,
        description: None,
        avatar: None,
        media_owner,
        subagent,
        cached_spent: Spent::default(),
        last_active_at: None,
    }
}
