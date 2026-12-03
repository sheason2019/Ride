//! The `agent-events` stream a client opens for its selected conversation: the
//! catch-up it asks from the version its copy stands at, the chunked updates it
//! reassembles, and the pushes it writes back.
//!
//! The stream is this module's own, and so is everything it carries: a large
//! snapshot crosses as bounded chunks here and never as one value through the
//! bus.

use super::replica;
use crate::wire::{Failure, STREAM_GONE, SyncFrame, decode_bytes, decode_vv, encode_vv};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::mpsc::UnboundedSender;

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

/// One conversation's stream as this client holds it: the channel a push goes
/// out on, the version the daemon stands at, and the update being reassembled.
struct Link {
    agent_id: String,
    server_vv: Arc<Mutex<Option<loro::VersionVector>>>,
    egress: UnboundedSender<String>,
}

static LINK: LazyLock<Mutex<Option<Link>>> = LazyLock::new(|| Mutex::new(None));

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

/// Opens the stream for `agent_id`: subscribes on `agent-events`, asking from
/// `seed` — the version the copy's cached base stands at — and spawns the
/// reader that keeps it current. None asks for the conversation whole, which is
/// what a copy with no base needs.
pub(crate) fn open(agent_id: &str, seed: Option<loro::VersionVector>) {
    close();
    let (egress, outbound) = tokio::sync::mpsc::unbounded_channel::<String>();
    let server_vv: Arc<Mutex<Option<loro::VersionVector>>> = Arc::new(Mutex::new(seed));
    let pending: Arc<Mutex<Option<Pending>>> = Arc::default();
    let held = Link {
        agent_id: agent_id.to_string(),
        server_vv: Arc::clone(&server_vv),
        egress,
    };
    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(held);
    let agent_id = agent_id.to_string();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        read(agent_id, server_vv, pending, outbound).await;
    }));
}

/// Closes the stream: the reader's outbound channel ending is what stops it.
pub(crate) fn close() {
    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The version the daemon stands at, as its `Ready` frame last named: what a
/// push exports against.
pub(crate) fn server_version(agent_id: &str) -> Option<loro::VersionVector> {
    with_link(agent_id, |link| {
        link.server_vv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    })
    .flatten()
}

/// Notes the version a push landed this copy at, so the reader's next export
/// aims past it.
pub(crate) fn note_pushed(agent_id: &str, landed: loro::VersionVector) {
    with_link(agent_id, |link| {
        let mut held = link.server_vv.lock().unwrap_or_else(|e| e.into_inner());
        held.get_or_insert_with(loro::VersionVector::new)
            .merge(&landed);
    });
}

/// Writes a frame on this conversation's stream, answering whether the link
/// took it.
pub(crate) async fn write(agent_id: &str, text: String) -> bool {
    let egress = with_link(agent_id, |link| link.egress.clone());
    let Some(egress) = egress else {
        return false;
    };
    egress.send(text).is_ok()
}

fn with_link<T>(agent_id: &str, f: impl FnOnce(&Link) -> T) -> Option<T> {
    let held = LINK.lock().unwrap_or_else(|e| e.into_inner());
    held.as_ref()
        .filter(|link| link.agent_id == agent_id)
        .map(f)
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
    server_vv: Arc<Mutex<Option<loro::VersionVector>>>,
    pending: Arc<Mutex<Option<Pending>>>,
    mut outbound: tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let mut attempt = 0u32;
    loop {
        let action = open_once(
            &agent_id,
            Arc::clone(&server_vv),
            Arc::clone(&pending),
            &mut outbound,
        )
        .await;
        if action == StepAction::Stop {
            return;
        }
        attempt = attempt.saturating_add(1);
        let wait = crate::wire::backoff(attempt);
        let link = crate::network::link_up();
        tokio::select! {
            _ = crate::platform::sleep(wait) => {}
            _ = link.notified() => attempt = 0,
        }
    }
}

/// One opening of the stream: subscribe, catch up, then serve the frames both
/// ways until the link ends or the daemon tells this reader to stop.
async fn open_once(
    agent_id: &str,
    server_vv: Arc<Mutex<Option<loro::VersionVector>>>,
    pending: Arc<Mutex<Option<Pending>>>,
    outbound: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
) -> StepAction {
    let mut inbound = crate::network::read(crate::channels::AGENT_EVENTS);
    let resume = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Pending::resume);
    let held = server_vv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let query = query_of(held.as_ref().filter(|vv| !vv.is_empty()), resume);
    let subscribe = serde_json::json!({ "id": agent_id, "query": query }).to_string();
    if !crate::network::emit(crate::channels::AGENT_EVENTS, None, subscribe).await {
        return StepAction::Resync;
    }
    loop {
        tokio::select! {
            incoming = inbound.recv() => {
                let Some(text) = incoming else { return StepAction::Resync };
                match step(agent_id, &text, &server_vv, &pending).await {
                    StepAction::Continue => {}
                    // A refusal ends this opening: the frames still queued are
                    // the old stream's last word, and reading them would answer
                    // the reopened subscription with what it was refused for.
                    ended => return ended,
                }
            }
            pushed = outbound.recv() => {
                let Some(text) = pushed else { return StepAction::Stop };
                if !crate::network::emit(crate::channels::AGENT_EVENTS, None, text).await {
                    return StepAction::Resync;
                }
            }
        }
    }
}

/// Applies one frame the daemon sent, and says what the reader does next.
async fn step(
    agent_id: &str,
    text: &str,
    server_vv: &Arc<Mutex<Option<loro::VersionVector>>>,
    pending: &Arc<Mutex<Option<Pending>>>,
) -> StepAction {
    match serde_json::from_str::<SyncFrame>(text) {
        Ok(SyncFrame::Update { update }) => match decode_bytes(&update) {
            Ok(bytes) => landed(agent_id, &bytes, pending, server_vv),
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
                    // A slice of an update this reader is not in: it lost the
                    // start, or the boundary fell between two reads. Asking
                    // again is what resumes it where it actually got to — and a
                    // slice of another update means the one held will never
                    // complete, so it goes.
                    *held = None;
                    return StepAction::Resync;
                }
                let held = held.as_mut().expect("matched just above");
                // A slice that does not begin where the held bytes end is a
                // gap: what is held stays, and the resume asks from its end.
                if held.bytes.len() != offset {
                    return StepAction::Resync;
                }
                held.bytes.extend_from_slice(&bytes);
                held.bytes.len()
            };
            acknowledge(agent_id, &id, acked).await;
            StepAction::Continue
        }
        Ok(SyncFrame::UpdateEnd { id }) => {
            let whole = {
                let mut held = pending.lock().unwrap_or_else(|e| e.into_inner());
                match held.as_ref().filter(|held| held.id == id) {
                    Some(pending) if pending.total == pending.bytes.len() => {
                        held.take().map(|pending| pending.bytes)
                    }
                    // The update ended early: what arrived stays, and the
                    // resume asks for the rest from there.
                    _ => return StepAction::Resync,
                }
            };
            match whole {
                Some(bytes) => landed(agent_id, &bytes, pending, server_vv),
                None => StepAction::Resync,
            }
        }
        // An ack for a push this side made, and a frame this build does not
        // know: neither changes the copy.
        Ok(SyncFrame::UpdateAck { .. }) | Err(_) => StepAction::Continue,
        Ok(SyncFrame::Ready { vv }) => {
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if let Err(err) = replica::attach_empty(agent_id) {
                replica::failed(agent_id, err);
                return StepAction::Resync;
            }
            if let Some(decoded) = decode_vv(&vv) {
                *server_vv.lock().unwrap_or_else(|e| e.into_inner()) = Some(decoded);
            }
            // The copy is at the daemon's version now, so what it holds that
            // the daemon lacks — a message written while the link was away —
            // is what a push sends.
            replica::note_ready(agent_id);
            replica::push_pending(agent_id).await;
            StepAction::Continue
        }
        Ok(SyncFrame::Error { failure }) => {
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
            // A refusal the daemon cannot mend by being asked again — a token
            // that is wrong, an agent that is gone — ends the retrying. A
            // broken link, a timeout and a goodbye from a replaced module are
            // all asks to subscribe again.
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

async fn acknowledge(agent_id: &str, id: &str, offset: usize) {
    if let Ok(text) = serde_json::to_string(&SyncFrame::UpdateAck {
        id: id.to_string(),
        offset,
    }) {
        let _ = write(agent_id, text).await;
    }
}

/// The bytes an update carried landed in this client's copy. A copy that will
/// not take them is one the daemon cannot aim from any more — a version this
/// side wrote past, a history rewritten under it — so the copy is dropped
/// whole: the next frame starts it again from the conversation, and a snapshot
/// that arrives then lands on a copy that holds nothing rather than being
/// applied to the broken one again.
fn landed(
    agent_id: &str,
    bytes: &[u8],
    pending: &Arc<Mutex<Option<Pending>>>,
    server_vv: &Arc<Mutex<Option<loro::VersionVector>>>,
) -> StepAction {
    let applied = if replica::holds(agent_id) {
        replica::apply(agent_id, bytes.to_vec())
    } else {
        replica::attach(agent_id, bytes)
    };
    if let Err(err) = applied {
        *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *server_vv.lock().unwrap_or_else(|e| e.into_inner()) = None;
        replica::drop_copy(agent_id);
        replica::failed(agent_id, err);
        return StepAction::Resync;
    }
    // What landed is the daemon's own doing: a push must not hand it back the
    // ops it just sent, so the version a push exports past moves up with the
    // copy.
    if let Ok(replica) = replica::of(agent_id) {
        let now = replica.view().version_now();
        let mut held = server_vv.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(vv) = held.as_mut() {
            vv.merge(&now);
        }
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
