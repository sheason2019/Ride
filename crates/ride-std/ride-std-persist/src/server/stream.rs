//! The conversation stream's frames: initial `Snapshot` or `Patch` catch-up,
//! bounded chunking with optional ACK pacing, and coalesced live `Event` pushes.

use super::sessions;
use crate::channels::AgentEvent;
use crate::ride::std_provider::types::PromptDelta;
use crate::store::HeldDoc;
use crate::wire::{
    AckWindow, Failure, FrameChunks, SNAPSHOT_WINDOW, STREAM_GONE, SyncFrame, UPDATE_WINDOW_BYTES,
};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

const MAX_FETCH_LIMIT: u32 = 500;

struct Query {
    epoch: Option<String>,
    seq: u64,
    chunked: bool,
    acked_flow: bool,
}

fn parse_query(query: &str) -> Query {
    let mut parsed = Query {
        epoch: None,
        seq: 0,
        chunked: false,
        acked_flow: false,
    };
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        if let Some((key, value)) = pair.split_once('=') {
            match key {
                "epoch" if !value.is_empty() => parsed.epoch = Some(value.to_string()),
                "seq" => parsed.seq = value.parse().unwrap_or(0),
                "chunks" => parsed.chunked = value == "1",
                "ack" => parsed.acked_flow = value == "1",
                _ => {}
            }
        }
    }
    parsed
}

struct StreamPeer {
    peer: String,
    chunked: bool,
    acked_flow: bool,
    inbound: UnboundedReceiver<String>,
    pending_fetches: VecDeque<(u64, u32)>,
    stop: watch::Receiver<()>,
}

impl StreamPeer {
    async fn send_frame(&mut self, frame: &SyncFrame, pace: bool) -> bool {
        let Ok(bytes) = serde_json::to_vec(frame) else {
            return false;
        };
        let mut chunks = FrameChunks::new(bytes, pace && self.chunked);
        let mut window =
            (pace && self.acked_flow).then(|| AckWindow::new(chunks.id(), UPDATE_WINDOW_BYTES));
        while let Some((text, chunk_start)) = chunks.next_frame() {
            if let (Some(win), Some(start)) = (window.as_mut(), chunk_start)
                && !self.wait_window(start, win).await
            {
                return false;
            }
            if !crate::network::emit(crate::channels::AGENT_EVENTS, Some(&self.peer), text).await {
                return false;
            }
        }
        true
    }

    async fn send_page(&mut self, held: &HeldDoc, start: u64, limit: u32) -> bool {
        let capped = limit.min(MAX_FETCH_LIMIT) as usize;
        let (epoch, records) = held.conversation.read(|d| d.fetch_page(start, capped));
        self.send_frame(&SyncFrame::Page { epoch, records }, true)
            .await
    }

    async fn flush_fetches(&mut self, held: &HeldDoc) -> bool {
        while let Some((start, limit)) = self.pending_fetches.pop_front() {
            if !self.send_page(held, start, limit).await {
                return false;
            }
        }
        true
    }

    async fn wait_window(&mut self, chunk_start: usize, window: &mut AckWindow) -> bool {
        while !window.can_send(chunk_start) {
            tokio::select! {
                _ = self.stop.changed() => return false,
                incoming = self.inbound.recv() => match incoming {
                    Some(text) => match serde_json::from_str::<SyncFrame>(&text) {
                        Ok(SyncFrame::Ack { id, offset }) => window.record_ack(id, offset),
                        Ok(SyncFrame::Fetch { start, limit }) => {
                            self.pending_fetches.push_back((start, limit));
                        }
                        _ => {}
                    },
                    None => return false,
                }
            }
        }
        true
    }
}

fn build_catchup(held: &HeldDoc, epoch: &str, since_seq: u64) -> (String, u64, Option<SyncFrame>) {
    held.conversation.read(|data| {
        let frame = if epoch.is_empty() {
            Some(SyncFrame::Snapshot {
                data: data.snapshot_window(SNAPSHOT_WINDOW),
            })
        } else {
            match data.patch_since(epoch, since_seq) {
                None => Some(SyncFrame::Snapshot {
                    data: data.snapshot_window(SNAPSHOT_WINDOW),
                }),
                Some(None) => None,
                Some(Some(patch)) => Some(SyncFrame::Patch { patch }),
            }
        };
        (data.meta.epoch.clone(), data.meta.seq, frame)
    })
}

fn is_streaming(event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::DraftDelta(_) | AgentEvent::ToolOutput(_))
}

fn push_coalesced(queue: &mut Vec<(u64, AgentEvent)>, seq: u64, ev: AgentEvent) {
    if let Some((last_seq, last_ev)) = queue.last_mut() {
        match (last_ev, &ev) {
            (AgentEvent::DraftDelta(prev), AgentEvent::DraftDelta(next)) => {
                match (&mut prev.delta, &next.delta) {
                    (PromptDelta::Text(a), PromptDelta::Text(b)) => {
                        a.push_str(b);
                        *last_seq = seq;
                        return;
                    }
                    (PromptDelta::Thinking(a), PromptDelta::Thinking(b)) => {
                        a.text.push_str(&b.text);
                        if b.signature.is_some() {
                            a.signature = b.signature.clone();
                        }
                        *last_seq = seq;
                        return;
                    }
                    _ => {}
                }
            }
            (AgentEvent::ToolOutput(prev), AgentEvent::ToolOutput(next))
                if prev.call_id == next.call_id =>
            {
                prev.chunk.push_str(&next.chunk);
                *last_seq = seq;
                return;
            }
            _ => {}
        }
    }
    queue.push((seq, ev));
}

async fn drain_coalesced(
    events: &mut tokio::sync::broadcast::Receiver<(u64, AgentEvent)>,
    first_seq: u64,
    first_ev: AgentEvent,
    sent_seq: u64,
    link: &mut StreamPeer,
) -> Option<(Vec<(u64, AgentEvent)>, bool)> {
    let coalesce = is_streaming(&first_ev);
    let mut queue = vec![(first_seq, first_ev)];
    if !coalesce {
        return Some((queue, false));
    }
    tokio::select! {
        _ = crate::network::sleep(sessions::PUSH_WINDOW) => {}
        _ = link.stop.changed() => return None,
    }
    if link.inbound.is_closed() {
        return None;
    }
    loop {
        match events.try_recv() {
            Ok((s, next)) if s > sent_seq => push_coalesced(&mut queue, s, next),
            Ok(_) => {}
            Err(TryRecvError::Lagged(_)) => return Some((queue, true)),
            Err(TryRecvError::Empty | TryRecvError::Closed) => return Some((queue, false)),
        }
    }
}

/// Serves one `agent-events` peer subscription until the peer closes, leaves,
/// or a newer subscription replaces it.
pub(crate) async fn serve(
    held: Arc<HeldDoc>,
    query: String,
    peer: String,
    inbound: UnboundedReceiver<String>,
    stop: watch::Receiver<()>,
) {
    let opts = parse_query(&query);
    let mut events = held.conversation.subscribe();
    let mut link = StreamPeer {
        peer,
        chunked: opts.chunked,
        acked_flow: opts.acked_flow,
        inbound,
        pending_fetches: VecDeque::new(),
        stop,
    };
    let (mut epoch, mut sent_seq, initial) =
        build_catchup(&held, opts.epoch.as_deref().unwrap_or(""), opts.seq);

    if let Some(frame) = initial
        && !link.send_frame(&frame, true).await
    {
        return;
    }
    let ready = SyncFrame::Ready {
        epoch: epoch.clone(),
        seq: sent_seq,
    };
    if !link.send_frame(&ready, false).await {
        return;
    }

    loop {
        if !link.flush_fetches(&held).await {
            return;
        }
        tokio::select! {
            biased;
            _ = link.stop.changed() => break,
            incoming = link.inbound.recv() => match incoming {
                Some(text) => {
                    if let Ok(SyncFrame::Fetch { start, limit }) =
                        serde_json::from_str::<SyncFrame>(&text)
                        && !link.send_page(&held, start, limit).await
                    {
                        break;
                    }
                }
                None => break,
            },
            recv = events.recv() => match recv {
                Ok((seq, ev)) => {
                    if seq <= sent_seq {
                        continue;
                    }
                    let Some((queue, lagged)) =
                        drain_coalesced(&mut events, seq, ev, sent_seq, &mut link).await
                    else {
                        break;
                    };
                    if lagged {
                        let (new_epoch, new_seq, catchup) = build_catchup(&held, &epoch, sent_seq);
                        epoch = new_epoch;
                        sent_seq = new_seq;
                        if let Some(frame) = catchup && !link.send_frame(&frame, true).await {
                            break;
                        }
                        continue;
                    }
                    for (s, event) in queue {
                        if !link.send_frame(&SyncFrame::Event { seq: s, event }, true).await {
                            return;
                        }
                        sent_seq = s;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    let (new_epoch, new_seq, catchup) = build_catchup(&held, &epoch, sent_seq);
                    epoch = new_epoch;
                    sent_seq = new_seq;
                    if let Some(frame) = catchup && !link.send_frame(&frame, true).await {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
            }
        }
    }
}

pub(crate) async fn goodbye(peer: &str) {
    let failure = Failure::new(
        STREAM_GONE,
        "the persistence module was replaced; subscribe again",
    )
    .with_status(503);
    let Ok(text) = serde_json::to_string(&SyncFrame::Error { failure }) else {
        return;
    };
    crate::network::emit(crate::channels::AGENT_EVENTS, Some(peer), text).await;
}
