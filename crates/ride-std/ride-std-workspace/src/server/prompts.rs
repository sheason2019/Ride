//! One agent's conversation, both ends, over one WebSocket.
//!
//! One document, one connection, two directions. When a client connects, it
//! declares the version its copy stands at (`?vv=`), and the daemon answers
//! with the live state whole, the ops the client lacks (or the snapshot whole
//! when none is held), and `ready` naming the version the daemon stands at.
//! From there both ends subscribe to their own document and send what they
//! wrote.

use crate::platform::wire::{decode_bytes as decode, decode_vv, encode_bytes as encode, encode_vv};
use crate::server::response::ServeError;
use crate::workspace::Ride;
use base64::Engine;
use chrono::Utc;
use futures::stream::BoxStream;
use ride_std_conversation::SyncFrame;
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, ImageSource};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;

/// Where a client hands the daemon its live store: the store's own bytes,
/// bare, the way a document update goes to its path. The store is not part of
/// The guards against one message being taken in twice are two, and each
/// owns one race:
///
/// - this sentinel keeps two passes of the same agent from running at once.
///   The pass is reached from several entries — every stream's frame that
///   carries an append, the daemon's own pass on every change and on its
///   timer — and no two of them are serialized against each other. A pass
///   that starts while another of the same agent is mid-walk would read the
///   same entries before the first marked them taken, and hand them over
///   twice. A pass that arrives while another runs skips its round; the
///   change that follows brings it back.
/// - the taken mark keeps one entry from being taken in twice across passes
///   that do not overlap.
///
/// Why skip rather than wait: a waiting pass would hold a stream's frame on
/// a walk the timer owns, and the pass it waits for marks what it read — the
/// next round takes the rest.
static CONSUMING: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
    std::sync::OnceLock::new();

/// Lets go of the agent a pass was walking when the pass ends, however it
/// ends — the guards sit on returns inside the walk.
struct Consuming(String);

impl Drop for Consuming {
    fn drop(&mut self) {
        if let Some(consuming) = CONSUMING.get() {
            let mut busy = consuming
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            busy.remove(&self.0);
        }
    }
}

/// Puts the agent's name in [`CONSUMING`] if no pass of theirs is walking
/// now, and tells whether it went in. The lock is held for the check alone:
/// the walk below runs with the sentinel set, not with the lock.
fn claim_consuming(agent_id: &str) -> bool {
    let consuming = CONSUMING.get_or_init(|| std::sync::Mutex::new(HashSet::new()));
    consuming
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(agent_id.to_string())
}

/// Takes a conversation's inbox in: each turn waiting in the document is
/// handed to the agent under the entry's own id, and the entry is then
/// marked taken — it waits only for the take-in, whose write takes it out of
/// the document and carries the turn to every side as the document moved.
/// The client that appended it has shown it from the moment it landed in its
/// own copy; this is where that wait ends. An entry the agent will not take
/// stays where it is, waiting for the next pass.
///
/// The taken mark is the guard that survives between passes: an entry whose
/// mark a rewind undid is a message the undo brought back, to be taken in
/// again — the run that answered it was undone with it.
async fn consume_inbox(
    workspace: &Arc<Ride>,
    agent_id: &str,
    agent: &Arc<crate::workspace::AgentRuntime>,
) {
    if !claim_consuming(agent_id) {
        return;
    }
    let _consumed = Consuming(agent_id.to_string());

    // Every message the inbox holds: each is one turn the agent has not read
    // yet, and the role it carries says what that turn is.
    for entry in agent.history().inbox() {
        let id = entry.id.to_string();
        if entry.taken.is_some() {
            // Taken in already: the entry waits for the take-in whose write
            // removes it. Queuing it again would answer it twice.
            continue;
        }
        if !take_in(workspace, agent_id, agent, &entry).await {
            return;
        }
        // A mark that did not land names an entry a take-back removed while
        // the take-in held it: the document no longer says it waits, so the
        // queue is told now rather than at the next document move.
        if !agent
            .history()
            .inbox_mark_taken(&id, Utc::now())
            .unwrap_or(false)
        {
            let keep = agent
                .history()
                .inbox()
                .into_iter()
                .map(|entry| entry.id)
                .collect();
            agent.retain_inbox(keep);
        }
    }
}

/// Takes `entry` in: the message reaches the agent's own inbox under the id
/// the document holds it by, so the take-in and the entry tell of one
/// message. False when it could not be taken in, and the pass stops where it
/// stands — the entry stays in the document, and the next pass tries again.
///
/// What the entry is decides what the agent is handed: a user's words as a
/// prompt, an answer as the tool result the run is waiting on. The role is
/// the whole of the distinction, and the document keeps one list for all of
/// it because all of it is one thing — a turn the agent has not read yet.
async fn take_in(
    workspace: &Arc<Ride>,
    agent_id: &str,
    agent: &Arc<crate::workspace::AgentRuntime>,
    entry: &crate::workspace::InboxEntry,
) -> bool {
    let id = entry.id.to_string();
    if let Err(err) = check_images(&entry.content) {
        eprintln!("warning: inbox entry {id} of {agent_id} did not read: {err}");
        let _ = agent.history().inbox_remove(&id);
        return true;
    }
    let item = match entry.role {
        ride_std_conversation::wit::ride::std_protocol::types::Role::User => {
            crate::workspace::InboxItem::Prompt(entry.content.clone())
        }
        role => {
            eprintln!("warning: inbox entry {id} of {agent_id} asks as {role:?}");
            let _ = agent.history().inbox_remove(&id);
            return true;
        }
    };
    let content = match item {
        crate::workspace::InboxItem::Prompt(content) => crate::workspace::InboxItem::Prompt(
            workspace.externalize_images(agent_id, content).await,
        ),
    };
    let crate::workspace::InboxItem::Prompt(content) = content;
    let (mut content, mut extra) =
        match crate::onion::ingest_prompt(agent_id, id.clone(), content, entry.extra.clone()).await
        {
            Ok(Some(kept)) => kept,
            Ok(None) => {
                let _ = agent.history().inbox_remove(&id);
                return true;
            }
            Err(err) => {
                eprintln!("warning: inbox entry {id} was refused by an onion policy: {err:?}");
                return false;
            }
        };
    // Extensions that know where a message came from may enrich its metadata
    // before the workspace supplies its own fallbacks. The chain is optional:
    // with no extension mounted, the caller's value stands unchanged.
    let frame = crate::ride::std_protocol::ext::PromptIngestFrame {
        agent_id: agent_id.to_string(),
        entry_id: id.clone(),
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        extra_json: serde_json::to_string(&extra).unwrap_or_else(|_| "{}".into()),
        accepted: true,
    };
    let chain = crate::ride::kernel::ride_network_host::Context::new();
    match ride_std_core::frame::emit_optional_slice::<
        crate::ride::std_protocol::ext::PromptIngestFrame,
    >(ride_std_core::channels::EXT_PROMPT_INGEST, &frame, &chain)
    .await
    {
        Ok(answer) if !answer.accepted => {
            let _ = agent.history().inbox_remove(&id);
            return true;
        }
        Ok(answer) => {
            extra = serde_json::from_str(&answer.extra_json).unwrap_or(extra);
            content = serde_json::from_str(&answer.content_json).unwrap_or(content);
        }
        Err(err) => {
            eprintln!("warning: inbox entry {id} was refused by an extension: {err:?}");
            return false;
        }
    }
    crate::workspace::conversation::media::normalize_ingest_extra(
        &mut extra,
        crate::workspace::conversation::media::now_rfc3339(),
    );
    let taken = if entry.notification {
        agent
            .notify(crate::workspace::InboxItem::Prompt(content), extra)
            .await
    } else {
        agent
            .send_as(
                crate::workspace::InboxItem::Prompt(content),
                extra,
                entry.id,
            )
            .await
    };
    match taken {
        // Taken in: the entry waits for the `TookIn` its send brings, and
        // that event is the write that takes it out — once the turn is a
        // record, which is what the mark on the entry is for. Removing it
        // here would leave nothing behind if this process stopped between
        // the send and the recording: the turn would be gone from the inbox
        // and never written.
        Ok(_) => true,
        Err(err) => {
            eprintln!("warning: inbox entry {id} of {agent_id} was not taken in: {err}");
            false
        }
    }
}

/// Keeps every open conversation's inbox moving, driven by the documents
/// themselves.
///
/// 为什么：消费不欠任何连接。一条消息等待被取走，从它进入文档起就是事实，
/// 与哪个屏幕正开着流无关：流断了、屏幕走了、一次没能排上的（agent 正忙），
/// 消费都要继续。所以每个打开的会话订阅自己的文档：客户端推上来一条，文档
/// 动了，订阅唤醒，就地试一遍。没有定时器，没有空转的扫描：文档不动，就没
/// 有事情要发生。
///
/// 冷 agent 不为订阅而打开：这里只走已打开的。
pub(crate) fn serve_inboxes(workspace: Arc<Ride>) {
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut watching: HashMap<String, loro::Subscription> = HashMap::new();
        let mut changes = workspace.changes.subscribe();
        watch_open(&workspace, &mut watching).await;
        loop {
            match changes.recv().await {
                Ok(_) => watch_open(&workspace, &mut watching).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    }));
}

/// Subscribes every opened agent that is not watched yet.
///
/// What wakes the pass is a turn waiting to be taken in. Anything else the
/// document does is not its: a token arriving, a record being written, a stop
/// settling — and the run being busy is the steady state of every token the
/// stream writes, so asking it would wake the pass once per token to read an
/// inbox it has already emptied.
async fn watch_open(workspace: &Arc<Ride>, watching: &mut HashMap<String, loro::Subscription>) {
    for agent in workspace.opened().await {
        let id = agent.id().to_string();
        if watching.contains_key(&id) {
            continue;
        }
        // What the document already holds is taken in now: a message that
        // landed before this pass watched the agent — the daemon restarting
        // over a document a client wrote to, an agent opened with an inbox
        // its last run left — is not a wake a subscription can hear, since
        // its write is older than the subscription.
        consume_inbox(workspace, &id, &agent).await;
        let (wake, mut woken) = tokio::sync::mpsc::unbounded_channel::<()>();
        let reading = agent.history().clone();
        let subscription = agent.history().subscribe(move || {
            if reading.inbox_has_waiting() {
                let _ = wake.send(());
            }
        });
        watching.insert(id.clone(), subscription);
        let workspace = workspace.clone();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            while woken.recv().await.is_some() {
                if let Ok(found) = workspace.agent(&id).await {
                    consume_inbox(&workspace, &id, &found).await;
                }
            }
        }));
    }
}

const PUSH_WINDOW: std::time::Duration = std::time::Duration::from_millis(16);

/// Bytes per `update-chunk`. A chunk stays well inside one timing window on
/// a slow link, so a reader that asked for chunks never sees the whole
/// snapshot as one long silent frame.
const UPDATE_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum unacked bytes kept in flight when a reader asks for ACK-paced
/// chunks (`ack=1`): 8 chunks (2 MiB raw, ~2.7 MiB base64) bounds memory on
/// both ends and stays far below the 256-frame egress queue while keeping
/// high-RTT links saturated.
const UPDATE_WINDOW_BYTES: usize = UPDATE_CHUNK_BYTES * 8;

/// Sliding byte window for one chunked update: caps how far ahead of the
/// reader's last `UpdateAck` the sender may emit chunks.
struct AckWindow {
    id: String,
    acked: usize,
    limit: usize,
}

impl AckWindow {
    fn new(id: String, from: usize, limit: usize) -> Self {
        Self {
            id,
            acked: from,
            limit,
        }
    }

    fn can_send(&self, chunk_start: usize) -> bool {
        chunk_start.saturating_sub(self.acked) < self.limit
    }

    fn record_ack(&mut self, id: &str, offset: usize) {
        if id == self.id {
            self.acked = self.acked.max(offset);
        }
    }
}

/// Names one update's bytes: the document version it was exported at. A reader
/// resuming mid-update asks for this same name, so a sender that still holds
/// those bytes resumes them and one that does not says so by naming another.
fn update_id(bytes: &[u8]) -> String {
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
    /// Nothing left to hand out.
    Done,
    /// The whole update in one frame: small enough, or chunks not asked for.
    Whole,
    /// `update-start` goes next.
    Start,
    /// A slice at this byte goes next.
    Slice(usize),
    /// `update-end` goes next.
    End,
}

/// One update, handed out a frame at a time: the bytes stay where they are and
/// a slice is encoded when the sender asks for it, so a 50 MB document costs
/// one slice of base64 at a time and never the whole of it.
struct UpdateFrames<'a> {
    bytes: &'a [u8],
    id: String,
    handed: Handed,
}

impl<'a> UpdateFrames<'a> {
    /// Frames for `bytes` from byte `from` on. A reader resuming is handed the
    /// slices after the byte it already holds, without the opening frame: it
    /// knows which update it is in the middle of.
    fn new(bytes: &'a [u8], chunked: bool, from: usize) -> Self {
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
    fn id(&self) -> &str {
        &self.id
    }

    /// Next frame plus the starting byte offset when it is an `UpdateChunk`.
    fn next_frame(&mut self) -> Option<(String, Option<usize>)> {
        match self.handed {
            Handed::Done => None,
            Handed::Whole => {
                self.handed = Handed::Done;
                let text = serde_json::to_string(&SyncFrame::Update {
                    update: encode(self.bytes),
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
                    update: encode(&self.bytes[offset..end]),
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

async fn handle_inbound(
    agent: &Arc<crate::workspace::AgentRuntime>,
    text: &str,
    window: Option<&mut AckWindow>,
) {
    match serde_json::from_str::<SyncFrame>(text) {
        Ok(SyncFrame::UpdateAck { id, offset }) => {
            if let Some(window) = window {
                window.record_ack(&id, offset);
            }
        }
        Ok(SyncFrame::Update { update }) => {
            let Ok(bytes) = decode(&update) else { return };
            let history = agent.history();
            if history.apply(&bytes).is_ok() {
                let _ = agent.settle_config().await;
                let keep = history.inbox().into_iter().map(|entry| entry.id).collect();
                agent.retain_inbox(keep);
            }
        }
        _ => {}
    }
}

/// Waits for `UpdateAck` frames until `chunk_start` fits within `window`,
/// continuing to apply any client `Update` frames that arrive in between.
/// Returns `false` if the peer closed its inbound channel.
async fn wait_window(
    inbound: &mut UnboundedReceiver<String>,
    agent: &Arc<crate::workspace::AgentRuntime>,
    chunk_start: usize,
    window: &mut AckWindow,
) -> bool {
    while !window.can_send(chunk_start) {
        let Some(incoming) = inbound.recv().await else {
            return false;
        };
        handle_inbound(agent, &incoming, Some(window)).await;
    }
    true
}

pub(crate) async fn ws_stream(
    workspace: Arc<Ride>,
    id: String,
    query: &str,
    mut inbound: UnboundedReceiver<String>,
) -> Result<BoxStream<'static, String>, ServeError> {
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("ws_stream: opening {id} query={query}");
    }
    workspace.agent_record(&id).await?;
    let mut held = None;
    let mut chunked = false;
    let mut acked_flow = false;
    let mut resume_id: Option<String> = None;
    let mut resume_from: Option<usize> = None;
    // What a reader that lost the link mid-update already holds: the update it
    // was in, and the byte it got to. Both or neither — a resume with a byte
    // and no update name is a reader from a build that did not have them.
    let mut resuming: Option<(String, usize)> = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "vv" => held = decode_vv(&value),
            "chunks" => chunked = value == "1",
            "ack" => acked_flow = value == "1",
            "update" => resume_id = Some(value.into_owned()),
            "offset" => resume_from = value.parse::<usize>().ok(),
            _ => {}
        }
    }
    if let (Some(update), Some(offset)) = (resume_id, resume_from) {
        resuming = Some((update, offset));
    }
    let out_stream = async_stream::stream! {
        // A stream reads the conversation; it does not own the agent's run.
        let Ok(agent) = workspace.agent(&id).await else {
            eprintln!("warning: stream of {id} did not open");
            return;
        };
        let history = agent.history().clone();
        let (touched, mut writes) = tokio::sync::mpsc::unbounded_channel::<()>();
        let watched = history.subscribe(move || {
            let _ = touched.send(());
        });
        let mut since = history.version_now();
        let document = history.document();
        // An opening a reader is in the middle of: the same document, exported
        // again, so the bytes it already holds still line up. The snapshot is
        // the document's version as well as its history, so an export of the
        // same conversation at the same version is the same bytes — which is
        // what makes resuming at a byte meaningful.
        if !chunked {
            resuming = None;
            acked_flow = false;
        }
        let pieces = match (&resuming, held) {
            (Some(_), _) => history.snapshot().await.ok().map(|bytes| vec![bytes]),
            (None, Some(from)) => Some(history.updates_since(&from)),
            (None, None) => history.snapshot().await.ok().map(|bytes| vec![bytes]),
        };
        let Some(pieces) = pieces else { return };
        for piece in pieces {
            let from = match &resuming {
                Some((wanted, offset)) if update_id(&piece) == *wanted => *offset,
                // The bytes this reader was in are gone — the conversation
                // moved past the version it was sent. Start it over rather
                // than let it stitch two documents into one. A reader that
                // held nothing starts at the beginning too.
                _ => 0,
            };
            let mut frames = UpdateFrames::new(&piece, chunked, from);
            let mut window = acked_flow
                .then(|| AckWindow::new(frames.id().to_string(), from, UPDATE_WINDOW_BYTES));
            while let Some((text, chunk_start)) = frames.next_frame() {
                if let (Some(win), Some(start)) = (window.as_mut(), chunk_start)
                    && !wait_window(&mut inbound, &agent, start, win).await
                {
                    return;
                }
                yield text;
            }
        }
        let Some(vv) = encode_vv(&since) else { return };
        if let Ok(ready_text) = serde_json::to_string(&SyncFrame::Ready { vv }) {
            yield ready_text;
        }
        loop {
            tokio::select! {
                biased;
                incoming = inbound.recv() => {
                    let Some(text) = incoming else { break };
                    handle_inbound(&agent, &text, None).await;
                }
                Some(()) = writes.recv() => {
                    crate::platform::rt::sleep(PUSH_WINDOW).await;
                    // The peer may have re-subscribed to another agent while
                    // this batch was gathering; its link (and our inbound) is
                    // then gone. Stop instead of leaking a frame the client
                    // would misapply to the agent it watches now.
                    if inbound.is_closed() {
                        break;
                    }
                    while writes.try_recv().is_ok() {}
                    let now = document.oplog_vv();
                    let Ok(bytes) = document.export(loro::ExportMode::updates(&since)) else {
                        continue;
                    };
                    since = now;
                    let mut frames = UpdateFrames::new(&bytes, chunked, 0);
                    let mut window = acked_flow
                        .then(|| AckWindow::new(frames.id().to_string(), 0, UPDATE_WINDOW_BYTES));
                    while let Some((text, chunk_start)) = frames.next_frame() {
                        if let (Some(win), Some(start)) = (window.as_mut(), chunk_start)
                            && !wait_window(&mut inbound, &agent, start, win).await
                        {
                            return;
                        }
                        yield text;
                    }
                }
            }
        }
        drop(watched);
    };
    Ok(Box::pin(out_stream))
}

/// An attached image must be base64 that decodes, under a MIME type.
fn check_images(content: &[ContentBlock]) -> Result<(), ServeError> {
    for (i, block) in content.iter().enumerate() {
        let ContentBlock::Image(ImageSource::Base64(image)) = block else {
            continue;
        };
        let media_type = image.media_type.trim();
        if media_type.is_empty() || !media_type.contains('/') {
            return Err(ServeError::InvalidRequest(format!(
                "block #{i}: media_type must be a non-empty MIME type, got {media_type:?}"
            )));
        }
        if image.data.is_empty() {
            return Err(ServeError::InvalidRequest(format!(
                "block #{i}: empty base64 data"
            )));
        }
        base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|e| ServeError::InvalidRequest(format!("block #{i}: invalid base64 ({e})")))?;
    }
    Ok(())
}

/// What a reassembly of one update's slices comes to, for a test that reads a
/// real document without standing up a socket.
#[doc(hidden)]
pub struct Reassembly {
    pub reassembled: Vec<u8>,
    pub slices: usize,
}

/// The bytes one update's slices rebuild, starting at `from`: the same reading
/// a client does, without a connection.
#[doc(hidden)]
pub fn frames_for_test(bytes: &[u8], from: usize) -> Reassembly {
    let mut reassembled = Vec::new();
    let mut slices = 0;
    for text in UpdateFrames::new(bytes, true, from) {
        if let Ok(SyncFrame::UpdateChunk { update, .. }) = serde_json::from_str::<SyncFrame>(&text)
        {
            reassembled.extend(decode(&update).expect("bytes"));
            slices += 1;
        }
    }
    // A resumed read starts at `from`, so what it rebuilds is `bytes[from..]`.
    Reassembly {
        reassembled,
        slices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frames an update crosses as, read back: the bytes they carry and
    /// where each slice said it began.
    /// A frame read back: the update id it starts, the slices it carried with
    /// where each said it began, and the id it ends.
    type Read = (Option<String>, Vec<(usize, Vec<u8>)>, Option<String>);

    fn read(bytes: &[u8], chunked: bool, from: usize) -> Read {
        let mut id = None;
        let mut total = 0;
        let mut slices = Vec::new();
        let mut ended = None;
        for text in UpdateFrames::new(bytes, chunked, from) {
            match serde_json::from_str::<SyncFrame>(&text).expect("a frame") {
                SyncFrame::Update { update } => {
                    slices.push((0, decode(&update).expect("bytes")));
                    id = Some(String::new());
                    total = bytes.len();
                }
                SyncFrame::UpdateStart {
                    id: named,
                    total: size,
                } => {
                    assert!(slices.is_empty(), "a start comes first");
                    id = Some(named);
                    total = size;
                }
                SyncFrame::UpdateChunk {
                    id: named,
                    offset,
                    update,
                } => {
                    assert_eq!(Some(named.clone()), id, "a slice names its update");
                    assert_eq!(offset, slices.iter().map(|(_, b)| b.len()).sum::<usize>());
                    slices.push((offset, decode(&update).expect("bytes")));
                }
                SyncFrame::UpdateEnd { id: named } => {
                    assert_eq!(Some(named), id, "an end names its update");
                    ended = Some(String::new());
                }
                other => panic!("unexpected frame {other:?}"),
            }
        }
        assert_eq!(total, bytes.len());
        (id, slices, ended)
    }

    #[test]
    fn a_large_update_crosses_in_bounded_frames() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 2 + 5).map(|i| i as u8).collect();
        let (id, slices, ended) = read(&bytes, true, 0);
        assert!(id.is_some(), "a large update names itself");
        assert!(ended.is_some(), "and says when it is over");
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
        let (_, slices, _) = read(b"small", true, 0);
        assert_eq!(slices.len(), 1);
        assert_eq!(slices[0].1, b"small");
    }

    #[test]
    fn a_reader_that_did_not_ask_for_chunks_gets_one_frame() {
        let bytes = vec![7u8; UPDATE_CHUNK_BYTES + 1];
        let (_, slices, _) = read(&bytes, false, 0);
        assert_eq!(slices.len(), 1);
        assert_eq!(slices[0].1, bytes);
    }

    /// The point of the offsets: a reader that broke at byte N asks from there
    /// and is handed the rest, without the opening frame it already had.
    #[test]
    fn a_resumed_update_hands_out_only_what_is_left() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 3).map(|i| i as u8).collect();
        let from = UPDATE_CHUNK_BYTES + 11;
        let frames: Vec<SyncFrame> = UpdateFrames::new(&bytes, true, from)
            .map(|text| serde_json::from_str(&text).expect("a frame"))
            .collect();
        assert!(
            frames
                .iter()
                .all(|frame| !matches!(frame, SyncFrame::UpdateStart { .. })),
            "a resume is not handed the opening again"
        );
        let first = match &frames[0] {
            SyncFrame::UpdateChunk { offset, .. } => *offset,
            other => panic!("a resume starts with a slice, got {other:?}"),
        };
        assert_eq!(first, from, "it starts at the byte the reader got to");
        let mut rest = Vec::new();
        for frame in &frames {
            if let SyncFrame::UpdateChunk { update, .. } = frame {
                rest.extend(decode(update).expect("bytes"));
            }
        }
        assert_eq!(rest, bytes[from..], "and what it gets completes the update");
    }

    /// The reason the slices are handed out one at a time: a whole big update
    /// is never encoded at once, so what a sender holds is one slice, not the
    /// document's base64 in full.
    #[test]
    fn slices_are_encoded_one_at_a_time() {
        let bytes = vec![9u8; UPDATE_CHUNK_BYTES * 40];
        let mut frames = UpdateFrames::new(&bytes, true, 0);
        // The opening frame carries no bytes at all.
        match serde_json::from_str::<SyncFrame>(&frames.next().expect("a start")).expect("a frame")
        {
            SyncFrame::UpdateStart { total, .. } => assert_eq!(total, bytes.len()),
            other => panic!("a start comes first, got {other:?}"),
        }
        let mut largest = 0usize;
        for text in frames {
            largest = largest.max(text.len());
        }
        // One slice's base64, not forty slices' worth.
        assert!(
            largest < UPDATE_CHUNK_BYTES.div_ceil(3) * 4 + 256,
            "a frame carried {largest} bytes"
        );
    }

    /// The shapes a resume has to survive, over a document big enough to have
    /// many slices: every offset a reader could break at lands it on the same
    /// bytes as an uninterrupted read.
    #[test]
    fn every_break_point_resumes_to_the_same_bytes() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 2 + 1234)
            .map(|i| (i * 7) as u8)
            .collect();
        let whole: Vec<u8> = UpdateFrames::new(&bytes, true, 0)
            .filter_map(
                |text| match serde_json::from_str::<SyncFrame>(&text).ok()? {
                    SyncFrame::UpdateChunk { update, .. } => decode(&update).ok(),
                    _ => None,
                },
            )
            .flatten()
            .collect();
        assert_eq!(whole, bytes);
        for cut in [
            1,
            UPDATE_CHUNK_BYTES - 1,
            UPDATE_CHUNK_BYTES,
            UPDATE_CHUNK_BYTES * 2,
            bytes.len() - 1,
        ] {
            let rest: Vec<u8> = UpdateFrames::new(&bytes, true, cut)
                .filter_map(
                    |text| match serde_json::from_str::<SyncFrame>(&text).ok()? {
                        SyncFrame::UpdateChunk { update, .. } => decode(&update).ok(),
                        _ => None,
                    },
                )
                .flatten()
                .collect();
            assert_eq!(
                rest,
                bytes[cut..],
                "breaking at {cut} lost or repeated bytes"
            );
        }
    }

    /// The real conversation on this machine, when one is pointed at: the
    /// slices rebuild a 50 MB document byte for byte, and a break anywhere in
    /// it resumes to the same bytes. Ignored by default, it reads a big file.
    #[test]
    #[ignore = "reads a real 50 MB conversation pointed at by RIDE_REAL_SNAPSHOT"]
    fn a_real_snapshot_survives_every_break_point() {
        let Ok(path) = std::env::var("RIDE_REAL_SNAPSHOT") else {
            return;
        };
        let bytes = std::fs::read(&path).expect("the snapshot reads");
        let whole = frames_for_test(&bytes, 0);
        assert_eq!(
            whole.reassembled, bytes,
            "an uninterrupted read rebuilds it"
        );
        assert!(
            whole.slices > 100,
            "a document this big crosses many slices"
        );
        for cut in [1, 1000, bytes.len() / 3, bytes.len() / 2, bytes.len() - 1] {
            let rest = frames_for_test(&bytes, cut);
            assert_eq!(
                rest.reassembled,
                bytes[cut..],
                "breaking at {cut} lost or repeated bytes"
            );
        }
    }

    /// Two updates of different bytes are told apart by name, which is what
    /// stops a reader from stitching the tail of one onto the head of another.
    #[test]
    fn an_update_is_named_by_its_bytes() {
        let one = vec![1u8; UPDATE_CHUNK_BYTES + 1];
        let other = vec![2u8; UPDATE_CHUNK_BYTES + 1];
        assert_ne!(update_id(&one), update_id(&other));
        assert_eq!(update_id(&one), update_id(&one.clone()));
    }

    /// A sliding ACK window lets up to `limit` bytes stay in flight, ignores
    /// ACKs for other updates or older offsets, and paces both fresh reads and
    /// mid-snapshot resumes without stalling on a partial tail chunk.
    #[test]
    fn ack_window_paces_chunks_and_ignores_stale_acks() {
        let bytes: Vec<u8> = (0..UPDATE_CHUNK_BYTES * 3 + 17)
            .map(|i| (i % 251) as u8)
            .collect();
        let mut frames = UpdateFrames::new(&bytes, true, 0);
        let id = frames.id().to_string();
        let mut window = AckWindow::new(id.clone(), 0, UPDATE_CHUNK_BYTES * 2);

        // UpdateStart has no chunk offset.
        let (_, start_offset) = frames.next_frame().expect("start");
        assert_eq!(start_offset, None);

        // First two chunks (0 and 256 KiB) fit within the 2-chunk window.
        let (_, off0) = frames.next_frame().expect("chunk 0");
        let (_, off1) = frames.next_frame().expect("chunk 1");
        assert_eq!(off0, Some(0));
        assert_eq!(off1, Some(UPDATE_CHUNK_BYTES));
        assert!(window.can_send(off0.unwrap()));
        assert!(window.can_send(off1.unwrap()));

        // Third chunk (512 KiB) must wait until the first chunk is ACKed.
        let (_, off2) = frames.next_frame().expect("chunk 2");
        assert_eq!(off2, Some(UPDATE_CHUNK_BYTES * 2));
        assert!(!window.can_send(off2.unwrap()));

        // Wrong update id does not open the window.
        window.record_ack("different-id", UPDATE_CHUNK_BYTES * 2);
        assert!(!window.can_send(off2.unwrap()));

        // ACKing the first chunk opens one slot, and an older ACK does not regress it.
        window.record_ack(&id, UPDATE_CHUNK_BYTES);
        window.record_ack(&id, 128);
        assert!(window.can_send(off2.unwrap()));

        // Partial tail chunk at 768 KiB still respects the window boundary.
        let (_, off3) = frames.next_frame().expect("chunk 3 (partial tail)");
        assert_eq!(off3, Some(UPDATE_CHUNK_BYTES * 3));
        assert!(!window.can_send(off3.unwrap()));
        window.record_ack(&id, UPDATE_CHUNK_BYTES * 2);
        assert!(window.can_send(off3.unwrap()));

        // Resumed window starts from the reader's non-aligned offset.
        let from = UPDATE_CHUNK_BYTES + 11;
        let resumed = AckWindow::new(id, from, UPDATE_CHUNK_BYTES);
        assert!(resumed.can_send(from));
        assert!(!resumed.can_send(from + UPDATE_CHUNK_BYTES));
    }
}
