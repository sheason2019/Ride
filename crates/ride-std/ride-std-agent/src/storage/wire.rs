//! `agent-events` sync frames, chunking, ACK pacing, and `Failure` helpers.

use super::types::{AgentEvent, Failure, InboxEntry, Record, Spent, Status};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SNAPSHOT_WINDOW: usize = 200;
pub const STREAM_GONE: &str = "stream_gone";
pub const UPDATE_CHUNK_BYTES: usize = 256 * 1024;
pub const UPDATE_WINDOW_BYTES: usize = UPDATE_CHUNK_BYTES * 8;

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
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncFrame {
    Snapshot {
        data: SnapshotData,
    },
    Patch {
        patch: PatchData,
    },
    Event {
        seq: u64,
        event: AgentEvent,
    },
    Fetch {
        start: u64,
        limit: u32,
    },
    Page {
        epoch: String,
        records: Vec<(usize, Record)>,
    },
    Chunk {
        id: u64,
        offset: usize,
        total: usize,
        data: String,
    },
    Ack {
        id: u64,
        offset: usize,
    },
    Ready {
        epoch: String,
        seq: u64,
    },
    Error {
        failure: Failure,
    },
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

pub fn encode_bytes(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

static NEXT_FRAME_ID: AtomicU64 = AtomicU64::new(1);

pub struct FrameChunks {
    bytes: Vec<u8>,
    id: u64,
    offset: usize,
    chunked: bool,
    done: bool,
}

impl FrameChunks {
    pub fn new(bytes: Vec<u8>, chunked: bool) -> Self {
        let single = !chunked || bytes.len() <= UPDATE_CHUNK_BYTES;
        Self {
            id: NEXT_FRAME_ID.fetch_add(1, Ordering::Relaxed),
            done: bytes.is_empty(),
            chunked: !single,
            offset: 0,
            bytes,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn next_frame(&mut self) -> Option<(String, Option<usize>)> {
        if self.done {
            return None;
        }
        if !self.chunked {
            self.done = true;
            return String::from_utf8(std::mem::take(&mut self.bytes))
                .ok()
                .map(|text| (text, None));
        }
        let start = self.offset;
        let end = (start + UPDATE_CHUNK_BYTES).min(self.bytes.len());
        self.offset = end;
        if end >= self.bytes.len() {
            self.done = true;
        }
        let text = serde_json::to_string(&SyncFrame::Chunk {
            id: self.id,
            offset: start,
            total: self.bytes.len(),
            data: encode_bytes(&self.bytes[start..end]),
        })
        .ok()?;
        Some((text, Some(start)))
    }
}

pub struct AckWindow {
    id: u64,
    acked: usize,
    limit: usize,
}

impl AckWindow {
    pub fn new(id: u64, limit: usize) -> Self {
        Self {
            id,
            acked: 0,
            limit,
        }
    }

    pub fn can_send(&self, chunk_start: usize) -> bool {
        chunk_start.saturating_sub(self.acked) < self.limit
    }

    pub fn record_ack(&mut self, id: u64, offset: usize) {
        if id == self.id {
            self.acked = self.acked.max(offset);
        }
    }
}
