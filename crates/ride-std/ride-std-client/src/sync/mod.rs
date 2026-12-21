//! Peer-side conversation replica cache & `agent-events` sync inside `ride-std-client`.

pub(crate) mod replica;
mod replica_apply;
mod sqlite;
pub(crate) mod stream;

use crate::client::api_error::ApiError;
use crate::protocol::types_ext::Extra;
use crate::protocol::wire::Failure;
pub(crate) use crate::ride::std_agent::events::{
    AgentEvent, InboxEntry, RecordEntry as Record, Spent, State, Status as PersistStatus,
};
use crate::ride::std_provider::types::Role;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

pub(crate) const AGENT_EVENTS_CATCHUP: &str = "ghcr.io/sheason2019/ride-api/agent#events/catchup";
pub(crate) const AGENT_EVENTS_PAGE: &str = "ghcr.io/sheason2019/ride-api/agent#events/page";
pub(crate) const FETCH_PAGE_SIZE: u32 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RowMove {
    Whole,
    Rows {
        listing: Option<usize>,
        changed: Vec<usize>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowsReply {
    pub entry: Option<Record>,
    pub results: Vec<Record>,
    pub row_count: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SnapshotReply {
    pub doc_id: u64,
    pub row_count: u64,
    pub inbox: Vec<InboxEntry>,
    pub status: Option<PersistStatus>,
    pub stamp: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MovedEvent {
    pub agent_id: String,
    pub whole: bool,
    pub listing: Option<u64>,
    pub changed: Vec<u64>,
    pub live_stamp: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SyncFailedEvent {
    pub agent_id: String,
    pub failure: Failure,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PersistEvent {
    Moved(MovedEvent),
    SyncFailed(SyncFailedEvent),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SnapshotData {
    pub epoch: String,
    pub seq: u64,
    pub row_count: u64,
    pub records: Vec<(usize, Record)>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<PersistStatus>,
    pub spent: Spent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PatchData {
    pub epoch: String,
    pub seq: u64,
    pub len: usize,
    pub records: Vec<(usize, Record)>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<PersistStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CatchupRequest {
    pub agent_id: String,
    #[serde(default)]
    pub epoch: Option<String>,
    pub since_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum CatchupDelta {
    Snapshot { data: SnapshotData },
    Patch { patch: PatchData },
    UpToDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CatchupReply {
    pub epoch: String,
    pub seq: u64,
    pub delta: CatchupDelta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PageFetchRequest {
    pub agent_id: String,
    pub start: u64,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PageFetchReply {
    pub epoch: String,
    pub records: Vec<(usize, Record)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LiveAgentFrame {
    pub epoch: String,
    pub prev_seq: u64,
    pub seq: u64,
    pub event: AgentEvent,
}

pub(crate) fn is_visible_row(record: &Record) -> bool {
    record.prompt.role != Role::ToolResult
}

impl Record {
    pub(crate) fn extra(&self) -> Extra {
        self.prompt.extra()
    }
}

impl PersistStatus {
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self, Self::Answering | Self::Compacting)
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Answering => "answering",
            Self::Compacting => "compacting",
            Self::Interrupted => "interrupted",
            Self::Failed(_) => "failed",
        }
    }
}

static ROOT: LazyLock<std::sync::Mutex<Option<String>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));
static READY: LazyLock<std::sync::Mutex<Option<String>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));
static CACHE_ROOT: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));

pub(super) fn db_file_for(agent_id: &str) -> Result<PathBuf, Failure> {
    let mut parts = Path::new(agent_id).components();
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
        return Err(Failure::new(
            "invalid_request",
            format!("`{agent_id}` is not a valid agent id"),
        ));
    }
    let root = CACHE_ROOT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| Failure::new("uninitialized", "client cache has no root yet"))?;
    Ok(root
        .join(agent_id)
        .join("conversation")
        .join("conversation.db"))
}

fn set_cache_root(root: &str) -> Result<(), Failure> {
    let path = Path::new(root.trim());
    if !path.is_absolute()
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err(Failure::new(
            "invalid_request",
            format!("cache root must be an absolute path, got `{root}`"),
        ));
    }
    std::fs::create_dir_all(path)
        .map_err(|err| Failure::new("io", format!("{}: {err}", path.display())))?;
    *CACHE_ROOT.write().unwrap_or_else(|e| e.into_inner()) = Some(path.to_path_buf());
    Ok(())
}

pub(crate) fn point_at(cache_root: String) {
    *ROOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(cache_root);
}

fn ensure_ready() -> Result<(), ApiError> {
    let mut opened = READY.lock().unwrap_or_else(|e| e.into_inner());
    let root = ROOT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| ApiError::Other("the client has no cache root yet".into()))?;
    if opened.as_deref() == Some(root.as_str()) {
        return Ok(());
    }
    set_cache_root(&root).map_err(ApiError::from)?;
    replica::clear_replicas();
    *opened = Some(root);
    Ok(())
}

pub(crate) fn select(agent_id: &str) -> Result<(), ApiError> {
    ensure_ready()?;
    replica::select(agent_id).map_err(ApiError::from)
}

pub(crate) fn unselect() {
    replica::unselect();
}

pub(crate) fn forget(agent_id: &str) {
    let _ = ensure_ready();
    replica::forget(agent_id);
}

pub(crate) fn rows(agent_id: &str, index: u64) -> Result<RowsReply, ApiError> {
    ensure_ready()?;
    let held = replica::get_held(agent_id).map_err(ApiError::from)?;
    let (entry, results, row_count) = held.row_slice(index as usize);
    if entry.is_none() && index < row_count {
        let start = (index / u64::from(FETCH_PAGE_SIZE)) * u64::from(FETCH_PAGE_SIZE);
        stream::request_page(agent_id, start, FETCH_PAGE_SIZE);
    }
    Ok(RowsReply {
        entry,
        results,
        row_count,
    })
}

pub(crate) fn snapshot(agent_id: &str) -> Result<SnapshotReply, ApiError> {
    ensure_ready()?;
    let held = replica::get_held(agent_id).map_err(ApiError::from)?;
    let (doc_id, row_count, inbox, status, stamp) = held.snapshot_meta();
    Ok(SnapshotReply {
        doc_id,
        row_count,
        inbox,
        status,
        stamp,
    })
}

pub(crate) async fn teardown() {
    replica::unselect();
    replica::flush_all().await;
}
