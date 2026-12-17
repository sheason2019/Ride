//! Peer-side `agent-events` WS subscription loop with chunk reassembly & ACK pacing.

use super::replica;
use super::{FETCH_PAGE_SIZE, STREAM_GONE, SyncFrame};
const FIRST_FRAME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
use crate::protocol::wire::{Failure, decode_bytes};
use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;

struct Pending {
    id: u64,
    total: usize,
    bytes: Vec<u8>,
}

type FetchChannel = (String, UnboundedSender<(u64, u32)>);

static STOP: LazyLock<Mutex<Option<watch::Sender<()>>>> = LazyLock::new(|| Mutex::new(None));
static FETCH_TX: LazyLock<Mutex<Option<FetchChannel>>> = LazyLock::new(|| Mutex::new(None));
static IN_FLIGHT: LazyLock<Mutex<BTreeSet<u64>>> = LazyLock::new(|| Mutex::new(BTreeSet::new()));
static READER: LazyLock<Mutex<Option<UnboundedSender<String>>>> =
    LazyLock::new(|| Mutex::new(None));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepAction {
    Continue,
    Resync,
    Stop,
}

fn open_reader() -> UnboundedReceiver<String> {
    let (tx, rx) = unbounded_channel();
    *READER.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    rx
}

pub(crate) fn deliver_frame(text: String) {
    let mut reader = READER.lock().unwrap_or_else(|e| e.into_inner());
    if reader.as_ref().is_some_and(|tx| tx.send(text).is_err()) {
        *reader = None;
    }
}

pub(crate) fn drop_reader() {
    *READER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn open(agent_id: &str) {
    close();
    let (stop_tx, stop_rx) = watch::channel(());
    *STOP.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
    let agent_id = agent_id.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        read(agent_id, stop_rx).await;
    }));
}

pub(crate) fn close() {
    *STOP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *FETCH_TX.lock().unwrap_or_else(|e| e.into_inner()) = None;
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub(crate) fn request_page(agent_id: &str, start: u64, limit: u32) {
    {
        let mut inflight = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if !inflight.insert(start) {
            return;
        }
    }
    let tx = FETCH_TX
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(id, _)| id == agent_id)
        .map(|(_, tx)| tx.clone());
    if let Some(tx) = tx
        && tx.send((start, limit)).is_ok()
    {
        return;
    }
    IN_FLIGHT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&start);
}

pub(crate) fn query_of(version: Option<&(String, u64)>) -> String {
    match version {
        Some((epoch, seq)) => format!("epoch={epoch}&seq={seq}&chunks=1&ack=1"),
        None => "chunks=1&ack=1".to_string(),
    }
}

fn backoff(attempt: u32) -> std::time::Duration {
    if attempt <= 1 {
        return std::time::Duration::ZERO;
    }
    let shift = attempt.saturating_sub(2).min(3);
    std::time::Duration::from_millis((250 << shift).min(2_000))
}

async fn read(agent_id: String, mut stop: watch::Receiver<()>) {
    let mut attempt = 0u32;
    loop {
        let action = open_once(&agent_id, &mut stop).await;
        if action == StepAction::Stop {
            return;
        }
        attempt = attempt.saturating_add(1);
        let wait = backoff(attempt);
        let link = crate::network::link_up();
        tokio::select! {
            _ = crate::network::sleep(wait) => {}
            _ = link.notified() => attempt = 0,
            _ = stop.changed() => return,
        }
    }
}

async fn open_once(agent_id: &str, stop: &mut watch::Receiver<()>) -> StepAction {
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let mut inbound = open_reader();
    let (fetch_tx, mut fetch_rx) = unbounded_channel();
    *FETCH_TX.lock().unwrap_or_else(|e| e.into_inner()) = Some((agent_id.to_string(), fetch_tx));
    let mut pending: Option<Pending> = None;
    let held = replica::version_of(agent_id);
    let query = query_of(held.as_ref());
    let subscribe = serde_json::json!({ "id": agent_id, "query": query }).to_string();
    if !crate::network::emit(super::AGENT_EVENTS, None, subscribe).await {
        return StepAction::Resync;
    }
    let mut heard_first = false;
    let mut first_deadline = std::pin::pin!(crate::network::sleep(FIRST_FRAME_TIMEOUT));
    loop {
        tokio::select! {
            incoming = inbound.recv() => {
                let Some(text) = incoming else { return StepAction::Resync };
                heard_first = true;
                match step(agent_id, &text, &mut pending).await {
                    StepAction::Continue => {}
                    ended => return ended,
                }
            }
            Some((start, limit)) = fetch_rx.recv() => {
                if let Ok(text) = serde_json::to_string(&SyncFrame::Fetch { start, limit }) {
                    let _ = crate::network::emit(super::AGENT_EVENTS, None, text).await;
                }
            }
            () = &mut first_deadline, if !heard_first => return StepAction::Resync,
            _ = stop.changed() => return StepAction::Stop,
        }
    }
}

fn apply_frame(agent_id: &str, frame: SyncFrame, pending: &mut Option<Pending>) -> StepAction {
    match frame {
        SyncFrame::Snapshot { data } => {
            IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).clear();
            if let Err(err) = replica::apply_snapshot(agent_id, data) {
                *pending = None;
                replica::failed(agent_id, err);
                return StepAction::Resync;
            }
            StepAction::Continue
        }
        SyncFrame::Patch { patch } => {
            if let Err(err) = replica::apply_patch(agent_id, patch) {
                *pending = None;
                replica::failed(agent_id, err);
                return StepAction::Resync;
            }
            StepAction::Continue
        }
        SyncFrame::Page { epoch, records } => {
            {
                let mut inflight = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
                if records.is_empty() {
                    inflight.clear();
                } else {
                    let page = u64::from(FETCH_PAGE_SIZE);
                    for (idx, _) in &records {
                        inflight.remove(&((*idx as u64 / page) * page));
                    }
                }
            }
            if let Err(err) = replica::apply_page(agent_id, &epoch, records) {
                *pending = None;
                replica::failed(agent_id, err);
                return StepAction::Resync;
            }
            StepAction::Continue
        }
        SyncFrame::Event { seq, event } => {
            if let Err(err) = replica::apply_event(agent_id, seq, &event) {
                *pending = None;
                replica::failed(agent_id, err);
                return StepAction::Resync;
            }
            StepAction::Continue
        }
        SyncFrame::Ready { epoch, seq } => {
            *pending = None;
            replica::note_ready(agent_id, epoch, seq);
            StepAction::Continue
        }
        SyncFrame::Error { failure } => {
            *pending = None;
            let code = failure.code.clone();
            let mended_by_asking = failure.status.is_none_or(|status| {
                !(400..500).contains(&status) || matches!(status, 408 | 425 | 429)
            });
            replica::failed(agent_id, failure);
            if code == STREAM_GONE || mended_by_asking {
                StepAction::Resync
            } else {
                StepAction::Stop
            }
        }
        SyncFrame::Fetch { .. } | SyncFrame::Chunk { .. } | SyncFrame::Ack { .. } => {
            StepAction::Continue
        }
    }
}

async fn step(agent_id: &str, text: &str, pending: &mut Option<Pending>) -> StepAction {
    match serde_json::from_str::<SyncFrame>(text) {
        Ok(SyncFrame::Chunk {
            id,
            offset,
            total,
            data,
        }) => {
            let Ok(bytes) = decode_bytes(&data) else {
                *pending = None;
                replica::failed(
                    agent_id,
                    Failure::new("conversation", "conversation: a chunk did not decode"),
                );
                return StepAction::Resync;
            };
            if offset == 0 {
                let mut buf = Vec::new();
                let _ = buf.try_reserve_exact(total);
                *pending = Some(Pending {
                    id,
                    total,
                    bytes: buf,
                });
            }
            let Some(held) = pending
                .as_mut()
                .filter(|held| held.id == id && held.total == total)
            else {
                *pending = None;
                return StepAction::Resync;
            };
            if held.bytes.len() != offset {
                *pending = None;
                return StepAction::Resync;
            }
            held.bytes.extend_from_slice(&bytes);
            let acked = held.bytes.len();
            if let Ok(ack) = serde_json::to_string(&SyncFrame::Ack { id, offset: acked }) {
                let _ = crate::network::emit(super::AGENT_EVENTS, None, ack).await;
            }
            if acked < total {
                return StepAction::Continue;
            }
            let assembled = pending.take().map(|h| h.bytes).unwrap_or_default();
            match serde_json::from_slice::<SyncFrame>(&assembled) {
                Ok(frame) => apply_frame(agent_id, frame, pending),
                Err(_) => StepAction::Resync,
            }
        }
        Ok(frame) => apply_frame(agent_id, frame, pending),
        Err(_) => StepAction::Continue,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_encodes_version_or_fresh_catchup() {
        assert_eq!(query_of(None), "chunks=1&ack=1");
        assert_eq!(
            query_of(Some(&("ep-1".to_string(), 7))),
            "epoch=ep-1&seq=7&chunks=1&ack=1"
        );
    }
}
