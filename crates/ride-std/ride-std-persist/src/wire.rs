//! The wire a conversation's two copies speak: the sync frames a link carries,
//! the chunked update that keeps one large snapshot from stalling a link, and
//! the sliding ACK window that paces it.
//!
//! This lives here, not in either end, because the sender and the receiver
//! must agree on it exactly: a frame shape that moved on one side and not the
//! other compiles and fails at runtime, and the two ends meet in this module.

use base64::Engine;
use serde::{Deserialize, Serialize};

/// The stable code a goodbye on a replaced daemon carries: the conversation is
/// intact on its disk, and its successor serves it.
pub const STREAM_GONE: &str = "stream_gone";

/// Bytes per `update-chunk`. A chunk stays well inside one timing window on a
/// slow link, so a reader that asked for chunks never sees the whole snapshot
/// as one long silent frame.
pub const UPDATE_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum unacked bytes kept in flight when a reader asks for ACK-paced
/// chunks (`ack=1`): 8 chunks (2 MiB raw) bounds memory on both ends.
pub const UPDATE_WINDOW_BYTES: usize = UPDATE_CHUNK_BYTES * 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncFrame {
    Update {
        update: String,
    },
    UpdateStart {
        id: String,
        total: usize,
    },
    UpdateChunk {
        id: String,
        offset: usize,
        update: String,
    },
    UpdateEnd {
        id: String,
    },
    UpdateAck {
        id: String,
        offset: usize,
    },
    Ready {
        vv: String,
    },
    Error {
        failure: Failure,
    },
}

/// A refusal, as the far end said it: a stable code a screen switches on, a
/// message, and the HTTP status when one applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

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

pub fn encode_vv(vv: &loro::VersionVector) -> Option<String> {
    serde_json::to_vec(vv)
        .ok()
        .map(|bytes| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// How long a retrying stream waits before its next open: nothing at first
/// (a link that broke is worth one immediate retry), then a quarter second
/// doubling to two.
pub fn backoff(attempt: u32) -> std::time::Duration {
    const BASE_MS: u64 = 250;
    const MAX_MS: u64 = 2_000;
    if attempt <= 1 {
        return std::time::Duration::ZERO;
    }
    let shift = attempt.saturating_sub(2).min(3);
    std::time::Duration::from_millis((BASE_MS << shift).min(MAX_MS))
}

pub fn decode_vv(text: &str) -> Option<loro::VersionVector> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Names one update's bytes: the hash of the bytes it carries. A reader
/// resuming mid-update asks for this same name, so a sender that still holds
/// those bytes resumes them and one that does not says so by naming another.
pub fn update_id(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .take(8)
        .fold(String::with_capacity(16), |mut text, byte| {
            text.push_str(&format!("{byte:02x}"));
            text
        })
}

/// Where an update's frames have got to.
#[derive(PartialEq)]
enum Handed {
    Done,
    Whole,
    Start,
    Slice(usize),
    End,
}

/// One update, handed out a frame at a time: the bytes stay where they are and
/// a slice is encoded when the sender asks for it, so a 50 MB document costs
/// one slice of base64 at a time and never the whole of it.
pub struct UpdateFrames<'a> {
    bytes: &'a [u8],
    id: String,
    handed: Handed,
}

impl<'a> UpdateFrames<'a> {
    /// Frames for `bytes` from byte `from` on. A reader resuming is handed the
    /// slices after the byte it already holds, without the opening frame: it
    /// knows which update it is in the middle of.
    pub fn new(bytes: &'a [u8], chunked: bool, from: usize) -> Self {
        let whole = !chunked || bytes.len() <= UPDATE_CHUNK_BYTES;
        let handed = if bytes.is_empty() {
            Handed::Done
        } else if whole {
            Handed::Whole
        } else if from >= bytes.len() {
            Handed::End
        } else if from == 0 {
            Handed::Start
        } else {
            Handed::Slice(from)
        };
        Self {
            bytes,
            id: update_id(bytes),
            handed,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Next frame plus the starting byte offset when it is an `UpdateChunk`.
    pub fn next_frame(&mut self) -> Option<(String, Option<usize>)> {
        match self.handed {
            Handed::Done => None,
            Handed::Whole => {
                self.handed = Handed::Done;
                let text = serde_json::to_string(&SyncFrame::Update {
                    update: encode_bytes(self.bytes),
                })
                .ok()?;
                Some((text, None))
            }
            Handed::Start => {
                self.handed = Handed::Slice(0);
                let text = serde_json::to_string(&SyncFrame::UpdateStart {
                    id: self.id.clone(),
                    total: self.bytes.len(),
                })
                .ok()?;
                Some((text, None))
            }
            Handed::Slice(offset) => {
                let end = (offset + UPDATE_CHUNK_BYTES).min(self.bytes.len());
                self.handed = if end >= self.bytes.len() {
                    Handed::End
                } else {
                    Handed::Slice(end)
                };
                let text = serde_json::to_string(&SyncFrame::UpdateChunk {
                    id: self.id.clone(),
                    offset,
                    update: encode_bytes(&self.bytes[offset..end]),
                })
                .ok()?;
                Some((text, Some(offset)))
            }
            Handed::End => {
                self.handed = Handed::Done;
                let text = serde_json::to_string(&SyncFrame::UpdateEnd {
                    id: self.id.clone(),
                })
                .ok()?;
                Some((text, None))
            }
        }
    }
}

impl Iterator for UpdateFrames<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        self.next_frame().map(|(text, _)| text)
    }
}

/// Sliding byte window for one chunked update: caps how far ahead of the
/// reader's last `UpdateAck` the sender may emit chunks.
pub struct AckWindow {
    id: String,
    acked: usize,
    limit: usize,
}

impl AckWindow {
    pub fn new(id: String, from: usize, limit: usize) -> Self {
        Self {
            id,
            acked: from,
            limit,
        }
    }

    pub fn can_send(&self, chunk_start: usize) -> bool {
        chunk_start.saturating_sub(self.acked) < self.limit
    }

    pub fn record_ack(&mut self, id: &str, offset: usize) {
        if id == self.id {
            self.acked = self.acked.max(offset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8], chunked: bool, from: usize) -> (Vec<(usize, Vec<u8>)>, bool, bool) {
        let mut slices = Vec::new();
        let mut started = false;
        let mut ended = false;
        for text in UpdateFrames::new(bytes, chunked, from) {
            match serde_json::from_str::<SyncFrame>(&text).expect("a frame") {
                SyncFrame::Update { update } => {
                    slices.push((0, decode_bytes(&update).expect("bytes")));
                }
                SyncFrame::UpdateStart { .. } => started = true,
                SyncFrame::UpdateChunk { offset, update, .. } => {
                    slices.push((offset, decode_bytes(&update).expect("bytes")));
                }
                SyncFrame::UpdateEnd { .. } => ended = true,
                other => panic!("unexpected frame {other:?}"),
            }
        }
        (slices, started, ended)
    }

    #[test]
    fn a_large_update_crosses_in_bounded_frames() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 2 + 5).map(|i| i as u8).collect();
        let (slices, started, ended) = read(&bytes, true, 0);
        assert!(started, "a large update names itself");
        assert!(ended, "and says when it is over");
        assert_eq!(slices.len(), 3);
        let mut reassembled = Vec::new();
        for (_, slice) in &slices {
            assert!(slice.len() <= UPDATE_CHUNK_BYTES);
            reassembled.extend_from_slice(slice);
        }
        assert_eq!(reassembled, bytes);
    }

    #[test]
    fn a_small_update_stays_one_frame() {
        let (slices, started, ended) = read(b"small", true, 0);
        assert!(!started && !ended);
        assert_eq!(slices.len(), 1);
        assert_eq!(slices[0].1, b"small");
    }

    #[test]
    fn a_resumed_update_hands_out_only_what_is_left() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 3).map(|i| i as u8).collect();
        let from = UPDATE_CHUNK_BYTES + 11;
        let (slices, started, _) = read(&bytes, true, from);
        assert!(!started, "a resume is not handed the opening again");
        assert_eq!(slices[0].0, from, "it starts at the byte the reader got to");
        let mut rest = Vec::new();
        for (_, slice) in slices {
            rest.extend(slice);
        }
        assert_eq!(rest, bytes[from..], "and what it gets completes the update");
    }

    #[test]
    fn slices_are_encoded_one_at_a_time() {
        let bytes = vec![9u8; UPDATE_CHUNK_BYTES * 40];
        let mut frames = UpdateFrames::new(&bytes, true, 0);
        match serde_json::from_str::<SyncFrame>(&frames.next().expect("a start")).expect("a frame")
        {
            SyncFrame::UpdateStart { total, .. } => assert_eq!(total, bytes.len()),
            other => panic!("a start comes first, got {other:?}"),
        }
        let mut largest = 0usize;
        for text in frames {
            largest = largest.max(text.len());
        }
        assert!(
            largest < UPDATE_CHUNK_BYTES.div_ceil(3) * 4 + 256,
            "a frame carried {largest} bytes"
        );
    }

    #[test]
    fn ack_window_paces_chunks_and_ignores_stale_acks() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 3 + 17)
            .map(|i| (i % 251) as u8)
            .collect();
        let mut frames = UpdateFrames::new(&bytes, true, 0);
        let id = frames.id().to_string();
        let mut window = AckWindow::new(id.clone(), 0, UPDATE_CHUNK_BYTES * 2);

        let (_, start_offset) = frames.next_frame().expect("start");
        assert_eq!(start_offset, None);

        let (_, off0) = frames.next_frame().expect("chunk 0");
        let (_, off1) = frames.next_frame().expect("chunk 1");
        assert!(window.can_send(off0.unwrap()));
        assert!(window.can_send(off1.unwrap()));

        let (_, off2) = frames.next_frame().expect("chunk 2");
        assert!(
            !window.can_send(off2.unwrap()),
            "the window paces the third"
        );

        window.record_ack("different-id", UPDATE_CHUNK_BYTES * 2);
        assert!(
            !window.can_send(off2.unwrap()),
            "another update's ack is ignored"
        );

        window.record_ack(&id, UPDATE_CHUNK_BYTES);
        window.record_ack(&id, 128);
        assert!(
            window.can_send(off2.unwrap()),
            "an ack opens a slot, an older one regresses none"
        );
    }

    #[test]
    fn two_updates_are_told_apart_by_name() {
        let one = vec![1u8; UPDATE_CHUNK_BYTES + 1];
        let other = vec![2u8; UPDATE_CHUNK_BYTES + 1];
        assert_ne!(update_id(&one), update_id(&other));
        assert_eq!(update_id(&one), update_id(&one.clone()));
    }
}
