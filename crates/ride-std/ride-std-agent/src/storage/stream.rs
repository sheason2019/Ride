//! Central conversation catch-up (`#events/catchup`), paging (`#events/page`),
//! and per-doc live delta publishing (`#events/live/<agent_id>`) over Zenoh pub/sub.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;

use super::store::HeldDoc;
use super::types::{AgentEvent, Failure, Status, StatusChangedEvent, is_streaming_event};
use super::wire::{
    CatchupDelta, CatchupReply, CatchupRequest, LiveAgentFrame, PageFetchReply, PageFetchRequest,
    SNAPSHOT_WINDOW,
};
use crate::contract::PromptDelta;
use crate::ride::kernel::bus::{self, CongestionControl, Priority, PublishOptions, PublishTarget};

const MAX_FETCH_LIMIT: u32 = 500;
const PUSH_WINDOW: Duration = Duration::from_millis(16);

pub(crate) fn live_channel(agent_id: &str) -> String {
    crate::contract::channels::agent_events_live(agent_id)
}

pub(crate) fn build_catchup(held: &HeldDoc, epoch: &str, since_seq: u64) -> CatchupReply {
    held.conversation.read(|data| {
        let delta = if epoch.is_empty() {
            CatchupDelta::Snapshot {
                data: data.snapshot_window(SNAPSHOT_WINDOW),
            }
        } else {
            match data.patch_since(epoch, since_seq) {
                None => CatchupDelta::Snapshot {
                    data: data.snapshot_window(SNAPSHOT_WINDOW),
                },
                Some(None) => CatchupDelta::UpToDate,
                Some(Some(patch)) => CatchupDelta::Patch { patch },
            }
        };
        CatchupReply {
            epoch: data.meta.epoch.clone(),
            seq: data.meta.seq,
            delta,
        }
    })
}

pub(crate) async fn handle_catchup(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: CatchupRequest = match serde_json::from_slice(payload) {
        Ok(req) => req,
        Err(err) => {
            return encode_result::<CatchupReply>(Err(Failure::new(
                "invalid_request",
                err.to_string(),
            )
            .with_status(400)));
        }
    };
    let reply = match super::ensure_open(&req.agent_id).await {
        Ok(held) => Ok(build_catchup(
            &held,
            req.epoch.as_deref().unwrap_or(""),
            req.since_seq,
        )),
        Err(err) => Err(err),
    };
    encode_result(reply)
}

pub(crate) async fn handle_page(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: PageFetchRequest = match serde_json::from_slice(payload) {
        Ok(req) => req,
        Err(err) => {
            return encode_result::<PageFetchReply>(Err(Failure::new(
                "invalid_request",
                err.to_string(),
            )
            .with_status(400)));
        }
    };
    let reply = match super::ensure_open(&req.agent_id).await {
        Ok(held) => {
            let capped = req.limit.min(MAX_FETCH_LIMIT) as usize;
            let (epoch, records) = held.conversation.read(|d| d.fetch_page(req.start, capped));
            Ok(PageFetchReply { epoch, records })
        }
        Err(err) => Err(err),
    };
    encode_result(reply)
}

fn encode_result<T: serde::Serialize>(res: Result<T, Failure>) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&res).map_err(|err| err.to_string())
}

fn push_coalesced(queue: &mut Vec<LiveAgentFrame>, frame: LiveAgentFrame) {
    if let Some(last) = queue.last_mut()
        && last.epoch == frame.epoch
        && last.seq == frame.prev_seq
    {
        match (&mut last.event, &frame.event) {
            (AgentEvent::DraftDelta(prev), AgentEvent::DraftDelta(next)) => {
                match (&mut prev.delta, &next.delta) {
                    (PromptDelta::Text(a), PromptDelta::Text(b)) => {
                        a.push_str(b);
                        last.seq = frame.seq;
                        return;
                    }
                    (PromptDelta::Thinking(a), PromptDelta::Thinking(b)) => {
                        a.text.push_str(&b.text);
                        if b.signature.is_some() {
                            a.signature = b.signature.clone();
                        }
                        last.seq = frame.seq;
                        return;
                    }
                    _ => {}
                }
            }
            (AgentEvent::ToolOutput(prev), AgentEvent::ToolOutput(next))
                if prev.call_id == next.call_id =>
            {
                prev.chunk.push_str(&next.chunk);
                last.seq = frame.seq;
                return;
            }
            _ => {}
        }
    }
    queue.push(frame);
}

/// Spawns one live delta publisher per open `HeldDoc`. Zenoh's router filters
/// frames when no peer subscribes to `#events/live/<agent_id>`.
pub(crate) fn spawn_doc_publisher(agent_id: String, held: Arc<HeldDoc>) {
    let channel = live_channel(&agent_id);
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut events = held.conversation.subscribe();
        let (mut sent_epoch, mut sent_seq) = held
            .conversation
            .read(|d| (d.meta.epoch.clone(), d.meta.seq));
        loop {
            let first = match events.recv().await {
                Ok((epoch, prev_seq, seq, event)) => LiveAgentFrame {
                    epoch,
                    prev_seq,
                    seq,
                    event,
                },
                Err(RecvError::Lagged(skipped)) => {
                    eprintln!(
                        "warning: live event stream lagged for {agent_id} (dropped {skipped}); nudging peer resync"
                    );
                    let (cur_epoch, cur_seq, cur_state) = held
                        .conversation
                        .read(|d| (d.meta.epoch.clone(), d.meta.seq, d.meta.state.clone()));
                    if cur_epoch != sent_epoch || cur_seq > sent_seq {
                        sent_epoch = cur_epoch.clone();
                        sent_seq = cur_seq;
                        let nudge = LiveAgentFrame {
                            epoch: cur_epoch,
                            prev_seq: cur_seq,
                            seq: cur_seq,
                            event: AgentEvent::StatusChanged(StatusChangedEvent {
                                agent_id: agent_id.clone(),
                                status: cur_state.unwrap_or(Status::Idle),
                                inbox_id: None,
                            }),
                        };
                        if let Ok(bytes) = serde_json::to_vec(&nudge) {
                            let _ = bus::publish(
                                channel.clone(),
                                bytes,
                                PublishOptions {
                                    target: PublishTarget::Broadcast,
                                    ordering_key: Some(agent_id.clone()),
                                    congestion: CongestionControl::Block,
                                    priority: Priority::InteractiveHigh,
                                    express: true,
                                    trace_id: None,
                                },
                            )
                            .await;
                        }
                    }
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            if first.epoch == sent_epoch && first.seq <= sent_seq {
                continue;
            }
            let coalesce = is_streaming_event(&first.event);
            let mut queue = vec![first];
            if coalesce {
                crate::foundation::sleep(PUSH_WINDOW).await;
                while let Ok((epoch, prev_seq, seq, event)) = events.try_recv() {
                    if epoch == sent_epoch && seq <= sent_seq {
                        continue;
                    }
                    push_coalesced(
                        &mut queue,
                        LiveAgentFrame {
                            epoch,
                            prev_seq,
                            seq,
                            event,
                        },
                    );
                }
            }
            for frame in queue {
                if frame.epoch == sent_epoch && frame.seq <= sent_seq {
                    continue;
                }
                sent_epoch = frame.epoch.clone();
                sent_seq = frame.seq;
                if let Ok(bytes) = serde_json::to_vec(&frame) {
                    let _ = bus::publish(
                        channel.clone(),
                        bytes,
                        PublishOptions {
                            target: PublishTarget::Broadcast,
                            ordering_key: Some(agent_id.clone()),
                            congestion: CongestionControl::Block,
                            priority: Priority::InteractiveHigh,
                            express: true,
                            trace_id: None,
                        },
                    )
                    .await;
                }
            }
        }
    }));
}
