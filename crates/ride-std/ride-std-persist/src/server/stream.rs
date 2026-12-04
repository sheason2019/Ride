//! The conversation stream's frames: the catch-up a subscription is answered
//! with, the chunked update a large snapshot crosses in, and the pushes that
//! follow. The whole of a document's bytes live and move here — they are never
//! marshalled onto the bus, which is why this half of the sync lives with the
//! document rather than with the workspace that serves it.

use super::registry::Opened;
use super::sessions;
use crate::wire::{
    AckWindow, Failure, STREAM_GONE, SyncFrame, UPDATE_WINDOW_BYTES, UpdateFrames, decode_vv,
    encode_vv, update_id,
};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;

/// The whole of an `agent-events` subscription: what was asked for under
/// `query`, and the frames the peer writes back.
pub(crate) fn frames(
    held: Arc<Opened>,
    query: String,
    mut inbound: UnboundedReceiver<String>,
) -> impl futures::Stream<Item = String> + Send + 'static {
    let mut since_vv: Option<loro::VersionVector> = None;
    let mut chunked = false;
    let mut acked_flow = false;
    let mut resume_id: Option<String> = None;
    let mut resume_from: Option<usize> = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "vv" => since_vv = decode_vv(&value),
            "chunks" => chunked = value == "1",
            "ack" => acked_flow = value == "1",
            "update" => resume_id = Some(value.into_owned()),
            "offset" => resume_from = value.parse::<usize>().ok(),
            _ => {}
        }
    }
    let resuming = match (resume_id, resume_from) {
        (Some(update), Some(offset)) if chunked => Some((update, offset)),
        _ => None,
    };
    async_stream::stream! {
        let conversation = held.conversation.clone();
        let (touched, mut writes) = tokio::sync::mpsc::unbounded_channel::<()>();
        let watched = conversation.subscribe(move || {
            let _ = touched.send(());
        });
        let mut since = conversation.version_now();
        let pieces = match (&resuming, &since_vv) {
            (Some(_), _) => conversation.snapshot().ok().map(|bytes| vec![bytes]),
            (None, Some(from)) => Some(conversation.updates_since(from)),
            (None, None) => conversation.snapshot().ok().map(|bytes| vec![bytes]),
        };
        let Some(pieces) = pieces else { return };
        for piece in pieces {
            let from = match &resuming {
                Some((wanted, offset)) if update_id(&piece) == *wanted => *offset,
                _ => 0,
            };
            let mut frames = UpdateFrames::new(&piece, chunked, from);
            let mut window = acked_flow
                .then(|| AckWindow::new(frames.id().to_string(), from, UPDATE_WINDOW_BYTES));
            while let Some((text, chunk_start)) = frames.next_frame() {
                if let (Some(win), Some(start)) = (window.as_mut(), chunk_start)
                    && !wait_window(&mut inbound, start, win).await
                {
                    return;
                }
                yield text;
            }
        }
        let Some(vv) = encode_vv(&since) else { return };
        if let Ok(ready) = serde_json::to_string(&SyncFrame::Ready { vv }) {
            yield ready;
        }
        loop {
            tokio::select! {
                biased;
                incoming = inbound.recv() => {
                    let Some(text) = incoming else { break };
                    handle_inbound(&text, None);
                }
                Some(()) = writes.recv() => {
                    crate::platform::sleep(sessions::PUSH_WINDOW).await;
                    if inbound.is_closed() {
                        break;
                    }
                    while writes.try_recv().is_ok() {}
                    let now = conversation.version_now();
                    let Ok(bytes) = conversation
                        .document()
                        .export(loro::ExportMode::updates(&since))
                    else {
                        continue;
                    };
                    since = now;
                    let mut frames = UpdateFrames::new(&bytes, chunked, 0);
                    let mut window = acked_flow
                        .then(|| AckWindow::new(frames.id().to_string(), 0, UPDATE_WINDOW_BYTES));
                    while let Some((text, chunk_start)) = frames.next_frame() {
                        if let (Some(win), Some(start)) = (window.as_mut(), chunk_start)
                            && !wait_window(&mut inbound, start, win).await
                        {
                            return;
                        }
                        yield text;
                    }
                }
            }
        }
        drop(watched);
    }
}

fn handle_inbound(text: &str, window: Option<&mut AckWindow>) {
    if let Ok(SyncFrame::UpdateAck { id, offset }) = serde_json::from_str::<SyncFrame>(text)
        && let Some(window) = window
    {
        window.record_ack(&id, offset);
    }
}

async fn wait_window(
    inbound: &mut UnboundedReceiver<String>,
    chunk_start: usize,
    window: &mut AckWindow,
) -> bool {
    while !window.can_send(chunk_start) {
        let Some(incoming) = inbound.recv().await else {
            return false;
        };
        handle_inbound(&incoming, Some(window));
    }
    true
}

/// Says goodbye on `peer`'s stream: a conversation whose module is being
/// replaced tells its reader to reopen, and the frame goes out on the wire it
/// is reading, not on this instance's own map of readers.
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
