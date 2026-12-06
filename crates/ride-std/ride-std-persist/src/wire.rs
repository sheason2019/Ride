//! The wire a conversation's two copies speak: snapshot/patch/event sync
//! frames, bounded chunk slicing, and the sliding ACK window that paces it.

use crate::channels::AgentEvent;
use crate::types::{InboxEntry, Record, Spent, Status};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Number of trailing records included in a fresh `SyncFrame::Snapshot`.
pub const SNAPSHOT_WINDOW: usize = 200;

/// Default page size requested when scrolling into sparse historical gaps.
pub const FETCH_PAGE_SIZE: u32 = 100;

/// Windowed catch-up snapshot sent on initial open or after an `epoch` change.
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

/// Incremental catch-up delta sent when the subscriber shares the current `epoch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchData {
    pub epoch: String,
    pub seq: u64,
    pub len: usize,
    pub records: Vec<(usize, Record)>,
    pub inbox: Vec<InboxEntry>,
    pub state: Option<Status>,
}

/// The stable code a goodbye on a replaced daemon carries: the conversation is
/// intact on its disk, and its successor serves it.
pub const STREAM_GONE: &str = "stream_gone";

/// Bytes per chunk. Keeps oversized snapshot/patch frames well inside one link
/// timing window.
pub const UPDATE_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum unacked bytes kept in flight when a reader asks for ACK-paced
/// chunks (`ack=1`): 8 chunks (2 MiB raw) bounds memory on both ends.
pub const UPDATE_WINDOW_BYTES: usize = UPDATE_CHUNK_BYTES * 8;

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

pub use crate::ride::std_agent::events::Failure;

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

pub fn decode_bytes(text: &str) -> Result<Vec<u8>, Failure> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|err| Failure::new("conversation", format!("conversation: {err}")))
}

/// How long a retrying stream waits before its next open: nothing at first,
/// then a quarter second doubling to two.
pub fn backoff(attempt: u32) -> std::time::Duration {
    const BASE_MS: u64 = 250;
    const MAX_MS: u64 = 2_000;
    if attempt <= 1 {
        return std::time::Duration::ZERO;
    }
    let shift = attempt.saturating_sub(2).min(3);
    std::time::Duration::from_millis((BASE_MS << shift).min(MAX_MS))
}

static NEXT_FRAME_ID: AtomicU64 = AtomicU64::new(1);

/// Slices one serialized `SyncFrame` JSON payload into bounded `Chunk` frames
/// when `chunked` is requested and the payload exceeds `UPDATE_CHUNK_BYTES`.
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

    /// Next text frame plus the starting byte offset when emitted as a `Chunk`.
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

/// Sliding byte window for one chunked transfer.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_frame_stays_single_json() {
        let raw = br#"{"type":"ready","epoch":"e1","seq":3}"#.to_vec();
        let mut chunks = FrameChunks::new(raw.clone(), true);
        let (frame, offset) = chunks.next_frame().expect("frame");
        assert_eq!(offset, None);
        assert_eq!(frame.as_bytes(), raw.as_slice());
        assert!(chunks.next_frame().is_none());
    }

    #[test]
    fn large_frame_splits_into_chunks_and_reassembles() {
        let payload = vec![b'a'; UPDATE_CHUNK_BYTES * 2 + 123];
        let mut chunks = FrameChunks::new(payload.clone(), true);
        let mut out = Vec::new();
        let mut count = 0;
        while let Some((text, start)) = chunks.next_frame() {
            assert!(start.is_some());
            count += 1;
            let SyncFrame::Chunk {
                offset,
                total,
                data,
                ..
            } = serde_json::from_str(&text).expect("chunk")
            else {
                panic!("expected Chunk");
            };
            assert_eq!(offset, out.len());
            assert_eq!(total, payload.len());
            out.extend_from_slice(&decode_bytes(&data).expect("b64"));
        }
        assert_eq!(count, 3);
        assert_eq!(out, payload);
    }

    #[test]
    fn ack_window_paces_chunks_and_ignores_stale_acks() {
        let mut window = AckWindow::new(10, UPDATE_WINDOW_BYTES);
        assert!(window.can_send(0));
        assert!(window.can_send(UPDATE_WINDOW_BYTES - UPDATE_CHUNK_BYTES));
        assert!(!window.can_send(UPDATE_WINDOW_BYTES));

        window.record_ack(99, UPDATE_CHUNK_BYTES * 8);
        assert!(!window.can_send(UPDATE_WINDOW_BYTES));

        window.record_ack(10, UPDATE_CHUNK_BYTES * 2);
        assert!(window.can_send(UPDATE_WINDOW_BYTES));
        assert!(window.can_send(UPDATE_WINDOW_BYTES + UPDATE_CHUNK_BYTES));
        assert!(!window.can_send(UPDATE_WINDOW_BYTES + UPDATE_CHUNK_BYTES * 2));
    }
}
