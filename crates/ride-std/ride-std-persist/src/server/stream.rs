//! The conversation stream's frames: initial `Snapshot` or `Patch` catch-up,
//! bounded chunking with optional ACK pacing, and coalesced live `Event` pushes.

use super::sessions;
use crate::channels::AgentEvent;
use crate::ride::std_provider::types::PromptDelta;
use crate::store::HeldDoc;
use crate::wire::{AckWindow, Failure, FrameChunks, STREAM_GONE, SyncFrame, UPDATE_WINDOW_BYTES};
use std::sync::Arc;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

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

async fn send_frame(
    peer: &str,
    frame: &SyncFrame,
    chunked: bool,
    acked_flow: bool,
    inbound: &mut UnboundedReceiver<String>,
    stop: &mut watch::Receiver<()>,
) -> bool {
    let Ok(bytes) = serde_json::to_vec(frame) else {
        return false;
    };
    let mut chunks = FrameChunks::new(bytes, chunked);
    let mut window = acked_flow.then(|| AckWindow::new(chunks.id(), UPDATE_WINDOW_BYTES));
    while let Some((text, chunk_start)) = chunks.next_frame() {
        if let (Some(win), Some(start)) = (window.as_mut(), chunk_start)
            && !wait_window(inbound, stop, start, win).await
        {
            return false;
        }
        if !crate::network::emit(crate::channels::AGENT_EVENTS, Some(peer), text).await {
            return false;
        }
    }
    true
}

fn build_catchup(held: &HeldDoc, epoch: &str, since_seq: u64) -> (String, u64, Option<SyncFrame>) {
    held.conversation.read(|data| {
        let frame = if epoch.is_empty() {
            Some(SyncFrame::Snapshot { data: data.clone() })
        } else {
            match data.patch_since(epoch, since_seq) {
                None => Some(SyncFrame::Snapshot { data: data.clone() }),
                Some(None) => None,
                Some(Some(patch)) => Some(SyncFrame::Patch { patch }),
            }
        };
        (data.epoch.clone(), data.seq, frame)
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

/// Serves one `agent-events` peer subscription until the peer closes, leaves,
/// or a newer subscription replaces it.
pub(crate) async fn serve(
    held: Arc<HeldDoc>,
    query: String,
    peer: String,
    mut inbound: UnboundedReceiver<String>,
    mut stop: watch::Receiver<()>,
) {
    let opts = parse_query(&query);
    let mut events = held.conversation.subscribe();
    let (mut epoch, mut sent_seq, initial) =
        build_catchup(&held, opts.epoch.as_deref().unwrap_or(""), opts.seq);

    if let Some(frame) = initial
        && !send_frame(
            &peer,
            &frame,
            opts.chunked,
            opts.acked_flow,
            &mut inbound,
            &mut stop,
        )
        .await
    {
        return;
    }
    if !send_frame(
        &peer,
        &SyncFrame::Ready {
            epoch: epoch.clone(),
            seq: sent_seq,
        },
        false,
        false,
        &mut inbound,
        &mut stop,
    )
    .await
    {
        return;
    }

    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => break,
            incoming = inbound.recv() => {
                if incoming.is_none() {
                    break;
                }
            }
            recv = events.recv() => match recv {
                Ok((seq, ev)) => {
                    if seq <= sent_seq {
                        continue;
                    }
                    let coalesce = is_streaming(&ev);
                    let mut queue = vec![(seq, ev)];
                    let mut lagged = false;
                    if coalesce {
                        tokio::select! {
                            _ = crate::network::sleep(sessions::PUSH_WINDOW) => {}
                            _ = stop.changed() => break,
                        }
                        if inbound.is_closed() {
                            break;
                        }
                        loop {
                            match events.try_recv() {
                                Ok((s, next)) if s > sent_seq => {
                                    push_coalesced(&mut queue, s, next);
                                }
                                Ok(_) => {}
                                Err(TryRecvError::Lagged(_)) => {
                                    lagged = true;
                                    break;
                                }
                                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                            }
                        }
                    }
                    if lagged {
                        let (new_epoch, new_seq, catchup) = build_catchup(&held, &epoch, sent_seq);
                        epoch = new_epoch;
                        sent_seq = new_seq;
                        if let Some(frame) = catchup
                            && !send_frame(&peer, &frame, opts.chunked, opts.acked_flow, &mut inbound, &mut stop).await
                        {
                            break;
                        }
                        continue;
                    }
                    for (s, event) in queue {
                        if !send_frame(
                            &peer,
                            &SyncFrame::Event { seq: s, event },
                            opts.chunked,
                            opts.acked_flow,
                            &mut inbound,
                            &mut stop,
                        )
                        .await
                        {
                            return;
                        }
                        sent_seq = s;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    let (new_epoch, new_seq, catchup) = build_catchup(&held, &epoch, sent_seq);
                    epoch = new_epoch;
                    sent_seq = new_seq;
                    if let Some(frame) = catchup
                        && !send_frame(&peer, &frame, opts.chunked, opts.acked_flow, &mut inbound, &mut stop).await
                    {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
            }
        }
    }
}

async fn wait_window(
    inbound: &mut UnboundedReceiver<String>,
    stop: &mut watch::Receiver<()>,
    chunk_start: usize,
    window: &mut AckWindow,
) -> bool {
    while !window.can_send(chunk_start) {
        tokio::select! {
            _ = stop.changed() => return false,
            incoming = inbound.recv() => match incoming {
                Some(text) => {
                    if let Ok(SyncFrame::Ack { id, offset }) =
                        serde_json::from_str::<SyncFrame>(&text)
                    {
                        window.record_ack(id, offset);
                    }
                }
                None => return false,
            }
        }
    }
    true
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
