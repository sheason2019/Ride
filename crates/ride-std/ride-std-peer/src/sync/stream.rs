//! Peer-side conversation sync loop backed by Zenoh pub/sub
//! (`#events/live/<agent_id>`), unary `#events/catchup`, and `#events/page`.

use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::watch;

use super::replica;
use super::{
    AGENT_EVENTS_CATCHUP, AGENT_EVENTS_PAGE, CatchupDelta, CatchupReply, CatchupRequest,
    LiveAgentFrame, PageFetchReply, PageFetchRequest,
};
use crate::protocol::wire::Failure;
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};

const SYNC_TIMEOUT_MS: u64 = 60_000;

static STOP: LazyLock<Mutex<Option<watch::Sender<()>>>> = LazyLock::new(|| Mutex::new(None));
static IN_FLIGHT: LazyLock<Mutex<BTreeSet<(String, u64)>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

fn live_channel(agent_id: &str) -> String {
    crate::contract::channels::agent_events_live(agent_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveDecision {
    Apply,
    Skip,
    Resync,
}

fn decide_live(
    cur_epoch: &str,
    cur_seq: u64,
    frame_epoch: &str,
    prev_seq: u64,
    seq: u64,
) -> LiveDecision {
    if cur_epoch.is_empty() || frame_epoch != cur_epoch {
        return LiveDecision::Resync;
    }
    if seq <= cur_seq {
        return LiveDecision::Skip;
    }
    if prev_seq == cur_seq {
        LiveDecision::Apply
    } else {
        LiveDecision::Resync
    }
}

pub(crate) fn open(agent_id: &str) {
    close();
    let (stop_tx, stop_rx) = watch::channel(());
    *STOP.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
    let agent_id = agent_id.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        run_sync(agent_id, stop_rx).await;
    }));
}

pub(crate) fn close() {
    *STOP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub(crate) fn request_page(agent_id: &str, start: u64, limit: u32) {
    let key = (agent_id.to_string(), start);
    if !IN_FLIGHT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return;
    }
    let agent_owned = agent_id.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let req = PageFetchRequest {
            agent_id: agent_owned.clone(),
            start,
            limit,
        };
        let res =
            request_central::<_, Result<PageFetchReply, Failure>>(AGENT_EVENTS_PAGE, &req).await;
        IN_FLIGHT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        match res {
            Ok(Ok(reply)) => {
                if let Err(err) = replica::apply_page(&agent_owned, &reply.epoch, reply.records) {
                    replica::failed(&agent_owned, err);
                }
            }
            Ok(Err(failure)) => replica::failed(&agent_owned, failure),
            Err(err) => replica::failed(&agent_owned, Failure::new("transport", err)),
        }
    }));
}

fn backoff(attempt: u32) -> Duration {
    if attempt <= 1 {
        return Duration::ZERO;
    }
    let shift = attempt.saturating_sub(2).min(3);
    Duration::from_millis((250 << shift).min(2_000))
}

fn is_terminal(failure: &Failure) -> bool {
    failure
        .status
        .is_some_and(|s| (400..500).contains(&s) && !matches!(s, 408 | 425 | 429))
}

async fn request_central<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    channel: &str,
    req: &Req,
) -> Result<Resp, String> {
    let payload = serde_json::to_vec(req).map_err(|err| err.to_string())?;
    let bytes = bus::request(
        channel.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(SYNC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await?;
    serde_json::from_slice(&bytes).map_err(|err| err.to_string())
}

fn apply_catchup(agent_id: &str, reply: CatchupReply) -> Result<(String, u64), Failure> {
    let applied = match reply.delta {
        CatchupDelta::Snapshot { data } => {
            IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).clear();
            replica::apply_snapshot(agent_id, data)
        }
        CatchupDelta::Patch { patch } => replica::apply_patch(agent_id, patch),
        CatchupDelta::UpToDate => Ok(()),
    };
    applied?;
    replica::note_ready(agent_id, reply.epoch.clone(), reply.seq);
    Ok((reply.epoch, reply.seq))
}

async fn wait_retry(
    attempt: &mut u32,
    link: &std::sync::Arc<tokio::sync::Notify>,
    stop: &mut watch::Receiver<()>,
) -> bool {
    *attempt = attempt.saturating_add(1);
    tokio::select! {
        _ = crate::network::sleep(backoff(*attempt)) => true,
        _ = link.notified() => {
            *attempt = 0;
            true
        }
        _ = stop.changed() => false,
    }
}

async fn catchup_until_ready(
    agent_id: &str,
    link: &std::sync::Arc<tokio::sync::Notify>,
    stop: &mut watch::Receiver<()>,
) -> Option<(String, u64)> {
    let mut attempt = 0u32;
    loop {
        let held = replica::version_of(agent_id);
        let req = CatchupRequest {
            agent_id: agent_id.to_string(),
            epoch: held.as_ref().map(|(e, _)| e.clone()),
            since_seq: held.as_ref().map_or(0, |(_, s)| *s),
        };
        match request_central::<_, Result<CatchupReply, Failure>>(AGENT_EVENTS_CATCHUP, &req).await
        {
            Ok(Ok(reply)) => match apply_catchup(agent_id, reply) {
                Ok(version) => return Some(version),
                Err(err) => {
                    replica::failed(agent_id, err);
                }
            },
            Ok(Err(failure)) => {
                let terminal = is_terminal(&failure);
                replica::failed(agent_id, failure);
                if terminal {
                    return None;
                }
            }
            Err(err) => {
                let failure = Failure::from_bus_error(err);
                let terminal = is_terminal(&failure);
                replica::failed(agent_id, failure);
                if terminal {
                    return None;
                }
            }
        }
        if !wait_retry(&mut attempt, link, stop).await {
            return None;
        }
    }
}

async fn run_sync(agent_id: String, mut stop: watch::Receiver<()>) {
    let link = crate::network::link_up();
    // Subscribe BEFORE initial catchup so no live delta slips through the gap;
    // any overlapping frame is ignored by `decide_live` (`seq <= cur_seq => Skip`).
    let mut sub = bus::subscribe(live_channel(&agent_id)).await.ok();
    let Some((mut cur_epoch, mut cur_seq)) = catchup_until_ready(&agent_id, &link, &mut stop).await
    else {
        return;
    };
    loop {
        let live_next = async {
            match sub.as_mut() {
                Some(s) => s.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(delivery) = live_next => {
                let Ok(live) = serde_json::from_slice::<LiveAgentFrame>(&delivery.payload()) else {
                    continue;
                };
                match decide_live(&cur_epoch, cur_seq, &live.epoch, live.prev_seq, live.seq) {
                    LiveDecision::Skip => continue,
                    LiveDecision::Resync => {
                        let Some(next) = catchup_until_ready(&agent_id, &link, &mut stop).await else {
                            return;
                        };
                        (cur_epoch, cur_seq) = next;
                    }
                    LiveDecision::Apply => {
                        match replica::apply_event(&agent_id, live.seq, &live.event) {
                            Ok(true) => cur_seq = live.seq,
                            Ok(false) => {
                                let Some(next) = catchup_until_ready(&agent_id, &link, &mut stop).await else {
                                    return;
                                };
                                (cur_epoch, cur_seq) = next;
                            }
                            Err(err) => {
                                replica::failed(&agent_id, err);
                                let Some(next) = catchup_until_ready(&agent_id, &link, &mut stop).await else {
                                    return;
                                };
                                (cur_epoch, cur_seq) = next;
                            }
                        }
                    }
                }
            }
            _ = link.notified() => {
                if sub.is_none() {
                    sub = bus::subscribe(live_channel(&agent_id)).await.ok();
                }
                let Some(next) = catchup_until_ready(&agent_id, &link, &mut stop).await else {
                    return;
                };
                (cur_epoch, cur_seq) = next;
            }
            _ = stop.changed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_decision_applies_contiguous_skips_stale_and_resyncs_gaps_or_epochs() {
        assert_eq!(decide_live("e1", 10, "e1", 10, 11), LiveDecision::Apply);
        assert_eq!(decide_live("e1", 10, "e1", 10, 14), LiveDecision::Apply);
        assert_eq!(decide_live("e1", 10, "e1", 9, 10), LiveDecision::Skip);
        assert_eq!(decide_live("e1", 10, "e1", 7, 8), LiveDecision::Skip);
        assert_eq!(decide_live("e1", 10, "e1", 11, 12), LiveDecision::Resync);
        assert_eq!(decide_live("e1", 10, "e2", 10, 11), LiveDecision::Resync);
        assert_eq!(decide_live("", 0, "e1", 0, 1), LiveDecision::Resync);
    }
}
