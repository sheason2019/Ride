//! `agent-events` typed catch-up, page-fetch, and live delta wire contracts.

use super::types::{AgentEvent, Failure, InboxEntry, Record, Spent, Status};
use serde::{Deserialize, Serialize};

pub const SNAPSHOT_WINDOW: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotData {
    pub epoch: String,
    pub seq: u64,
    pub row_count: u64,
    pub records: Vec<(usize, Record)>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
    pub spent: Spent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchData {
    pub epoch: String,
    pub seq: u64,
    pub len: usize,
    pub records: Vec<(usize, Record)>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatchupRequest {
    pub agent_id: String,
    #[serde(default)]
    pub epoch: Option<String>,
    pub since_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CatchupDelta {
    Snapshot { data: SnapshotData },
    Patch { patch: PatchData },
    UpToDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatchupReply {
    pub epoch: String,
    pub seq: u64,
    pub delta: CatchupDelta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageFetchRequest {
    pub agent_id: String,
    pub start: u64,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageFetchReply {
    pub epoch: String,
    pub records: Vec<(usize, Record)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveAgentFrame {
    pub epoch: String,
    pub prev_seq: u64,
    pub seq: u64,
    pub event: AgentEvent,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }
}
