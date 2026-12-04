//! The `agent-events` stream a client opens for its selected conversation: the
//! catch-up it asks from the version its copy stands at, and the chunked
//! updates it reassembles.

use super::replica;
use crate::wire::{Failure, STREAM_GONE, SyncFrame, decode_bytes, encode_vv};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::watch;

/// A large update being assembled: which one, how big, and what has arrived.
struct Pending {
    id: String,
    total: usize,
    bytes: Vec<u8>,
}

impl Pending {
    /// Where a resume asks this update to continue from: the byte it got to.
    fn resume(&self) -> (String, usize) {
        (self.id.clone(), self.bytes.len())
    }
}

static STOP: LazyLock<Mutex<Option<watch::Sender<()>>>> = LazyLock::new(|| Mutex::new(None));

/// What one frame the daemon sent leaves the reader to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepAction {
    /// The frame landed, or did not and was harmless: read the next one.
    Continue,
    /// The reader's copy and the daemon's parted ways: reopen from what the
    /// copy holds — mid-update if the bytes so far are still there.
    Resync,
    /// The daemon refused in a way retrying cannot mend — a token that is
    /// wrong, an agent that is gone: stop until something else asks again.
    Stop,
}

/// Opens the stream for `agent_id` and spawns the reader that keeps it
/// current.
pub(crate) fn open(agent_id: &str) {
    close();
    let (stop_tx, stop_rx) = watch::channel(());
    *STOP.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
    let pending: Arc<Mutex<Option<Pending>>> = Arc::default();
    let agent_id = agent_id.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        read(agent_id, pending, stop_rx).await;
    }));
}

/// Closes the stream: dropping the sender wakes the reader to stop.
pub(crate) fn close() {
    *STOP.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// What one subscription asks the daemon for: catch-up chunks it must ack, from
/// the version the copy holds — or from the start of an update it is in the
/// middle of, so a link that dropped mid-snapshot asks for the rest instead of
/// the whole of it again. A copy with no base names no version at all: the
/// daemon's answer is the conversation whole.
pub(crate) fn query_of(
    version: Option<&loro::VersionVector>,
    resume: Option<(String, usize)>,
) -> String {
    let mut query = match version.and_then(encode_vv) {
        Some(vv) => format!("vv={vv}&chunks=1&ack=1"),
        None => "chunks=1&ack=1".to_string(),
    };
    if let Some((update, offset)) = resume {
        query.push_str(&format!("&update={update}&offset={offset}"));
    }
    query
}

/// The reader: opens the subscription, applies every frame it carries, and
/// reopens on a fresh link.
async fn read(
    agent_id: String,
    pending: Arc<Mutex<Option<Pending>>>,
    mut stop: watch::Receiver<()>,
) {
    let mut attempt = 0u32;
    loop {
        let action = open_once(&agent_id, &pending, &mut stop).await;
        if action == StepAction::Stop {
            return;
        }
        attempt = attempt.saturating_add(1);
        let wait = crate::wire::backoff(attempt);
        let link = crate::network::link_up();
        tokio::select! {
            _ = crate::network::sleep(wait) => {}
            _ = link.notified() => attempt = 0,
            _ = stop.changed() => return,
        }
    }
}

/// One opening of the stream: subscribe, catch up, then read frames until the
/// link ends or this reader is closed.
async fn open_once(
    agent_id: &str,
    pending: &Arc<Mutex<Option<Pending>>>,
    stop: &mut watch::Receiver<()>,
) -> StepAction {
    let mut inbound = crate::network::read(crate::channels::AGENT_EVENTS);
    let resume = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Pending::resume);
    let held = replica::version_of(agent_id);
    let query = query_of(held.as_ref(), resume);
    let subscribe = serde_json::json!({ "id": agent_id, "query": query }).to_string();
    if !crate::network::emit(crate::channels::AGENT_EVENTS, None, subscribe).await {
        return StepAction::Resync;
    }
    loop {
        tokio::select! {
            incoming = inbound.recv() => {
                let Some(text) = incoming else { return StepAction::Resync };
                match step(agent_id, &text, pending).await {
                    StepAction::Continue => {}
                    // A refusal ends this opening: the frames still queued are
                    // the old stream's last word, and reading them would answer
                    // the reopened subscription with what it was refused for.
                    ended => return ended,
                }
            }
            _ = stop.changed() => return StepAction::Stop,
        }
    }
}

/// Applies one frame the daemon sent, and says what the reader does next.
async fn step(agent_id: &str, text: &str, pending: &Arc<Mutex<Option<Pending>>>) -> StepAction {
    match serde_json::from_str::<SyncFrame>(text) {
        Ok(SyncFrame::Update { update }) => match decode_bytes(&update) {
            Ok(bytes) => landed(agent_id, &bytes, pending),
            Err(err) => {
                replica::failed(agent_id, err);
                StepAction::Continue
            }
        },
        Ok(SyncFrame::UpdateStart { id, total }) => {
            let mut bytes = Vec::new();
            let _ = bytes.try_reserve_exact(total);
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(Pending { id, total, bytes });
            StepAction::Continue
        }
        Ok(SyncFrame::UpdateChunk { id, offset, update }) => {
            let Ok(bytes) = decode_bytes(&update) else {
                *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
                replica::failed(
                    agent_id,
                    Failure::new("conversation", "conversation: a chunk did not decode"),
                );
                return StepAction::Resync;
            };
            let acked = {
                let mut held = pending.lock().unwrap_or_else(|e| e.into_inner());
                let matched = held.as_ref().is_some_and(|held| held.id == id);
                if !matched {
                    *held = None;
                    return StepAction::Resync;
                }
                let held = held.as_mut().expect("matched just above");
                if held.bytes.len() != offset {
                    return StepAction::Resync;
                }
                held.bytes.extend_from_slice(&bytes);
                held.bytes.len()
            };
            acknowledge(&id, acked).await;
            StepAction::Continue
        }
        Ok(SyncFrame::UpdateEnd { id }) => {
            let whole = {
                let mut held = pending.lock().unwrap_or_else(|e| e.into_inner());
                match held.as_ref().filter(|held| held.id == id) {
                    Some(pending) if pending.total == pending.bytes.len() => {
                        held.take().map(|pending| pending.bytes)
                    }
                    _ => return StepAction::Resync,
                }
            };
            match whole {
                Some(bytes) => landed(agent_id, &bytes, pending),
                None => StepAction::Resync,
            }
        }
        Ok(SyncFrame::UpdateAck { .. }) | Err(_) => StepAction::Continue,
        Ok(SyncFrame::Ready { .. }) => {
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
            replica::note_ready(agent_id);
            StepAction::Continue
        }
        Ok(SyncFrame::Error { failure }) => {
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
    }
}

async fn acknowledge(id: &str, offset: usize) {
    if let Ok(text) = serde_json::to_string(&SyncFrame::UpdateAck {
        id: id.to_string(),
        offset,
    }) {
        let _ = crate::network::emit(crate::channels::AGENT_EVENTS, None, text).await;
    }
}

/// The bytes an update carried landed in this client's copy. A copy that will
/// not take them is dropped whole so the next frame starts again from the
/// conversation.
fn landed(agent_id: &str, bytes: &[u8], pending: &Arc<Mutex<Option<Pending>>>) -> StepAction {
    let applied = if replica::holds(agent_id) {
        replica::apply(agent_id, bytes.to_vec())
    } else {
        replica::attach(agent_id, bytes)
    };
    if let Err(err) = applied {
        *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        replica::drop_copy(agent_id);
        replica::failed(agent_id, err);
        return StepAction::Resync;
    }
    StepAction::Continue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_with_no_base_asks_for_the_conversation_whole() {
        let query = query_of(None, None);
        assert_eq!(query, "chunks=1&ack=1");
        assert!(!query.contains("vv="), "an empty version names nothing");
    }

    #[test]
    fn a_copy_with_a_base_asks_from_the_version_it_holds() {
        let mut vv = loro::VersionVector::new();
        vv.insert(loro::PeerID::from(7u64), 3);
        let query = query_of(Some(&vv), None);
        assert!(query.starts_with("vv="), "got `{query}`");
        assert!(query.contains("chunks=1&ack=1"));
        assert!(!query.contains("update="));
    }

    #[test]
    fn a_copy_mid_update_asks_for_the_rest_of_it() {
        let mut vv = loro::VersionVector::new();
        vv.insert(loro::PeerID::from(7u64), 3);
        let query = query_of(Some(&vv), Some(("abc123".into(), 4096)));
        assert!(query.contains("vv="));
        assert!(query.contains("&update=abc123&offset=4096"));
    }

    #[test]
    fn a_resume_without_a_version_still_names_the_update() {
        let query = query_of(None, Some(("abc123".into(), 512)));
        assert_eq!(query, "chunks=1&ack=1&update=abc123&offset=512");
    }
}
