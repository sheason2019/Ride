//! One agent's conversation, both ends, over one WebSocket: the parts that are
//! not the conversation's wire.
//!
//! The wire itself — the catch-up, the chunked update, the pushes — belongs to
//! `ride-std-persist` now, along with the document those bytes are. What stays
//! here is the daemon's own reading of it: the inbox a turn is taken in from,
//! and the pass that does the taking. That pass is driven by the persistence
//! module's events rather than by a stream this crate serves, so a message
//! reaches its agent whether or not any screen is reading.
//!
//! Why the guards are here at all: taking a turn in is neither the stream's
//! business nor the pass's own, it is the conversation's. Two writes can wake
//! the same pass — a client's append and the take-in's own mark — and neither
//! waits for the other.

use crate::ride::std_provider::types::{ContentBlock, ImageSource};
use crate::server::response::ServeError;
use crate::workspace::Ride;
use base64::Engine;
use std::collections::HashSet;
use std::sync::Arc;

/// The guards against one message being taken in twice are two, and each
/// owns one race:
///
/// - this sentinel keeps two passes of the same agent from running at once.
///   The pass is reached from several entries — every event the persistence
///   module announces, the daemon's own pass on every change and on its
///   timer — and no two of them are serialized against each other. A pass
///   that starts while another of the same agent is mid-walk would read the
///   same entries before the first marked them taken, and hand them over
///   twice. A pass that arrives while another runs skips its round; the
///   change that follows brings it back.
/// - the taken mark keeps one entry from being taken in twice across passes
///   that do not overlap.
///
/// Why skip rather than wait: a waiting pass would hold a frame on a walk the
/// timer owns, and the pass it waits for marks what it read — the next round
/// takes the rest.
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
pub(crate) async fn consume_inbox(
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
    for entry in agent.history().inbox().await {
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
        if !agent.history().inbox_mark_taken(&id).await.unwrap_or(false) {
            let keep = agent
                .history()
                .inbox()
                .await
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
        let _ = agent.history().inbox_remove(&id).await;
        return true;
    }
    let item = match entry.role {
        crate::ride::std_provider::types::Role::User => {
            crate::workspace::InboxItem::Prompt(entry.content.clone())
        }
        role => {
            eprintln!("warning: inbox entry {id} of {agent_id} asks as {role:?}");
            let _ = agent.history().inbox_remove(&id).await;
            return true;
        }
    };
    let content = match item {
        crate::workspace::InboxItem::Prompt(content) => crate::workspace::InboxItem::Prompt(
            workspace.externalize_images(agent_id, content).await,
        ),
    };
    let crate::workspace::InboxItem::Prompt(content) = content;
    let (content, mut extra) =
        match crate::onion::ingest_prompt(agent_id, id.clone(), content, entry.extra.clone()).await
        {
            Ok(Some(kept)) => kept,
            Ok(None) => {
                let _ = agent.history().inbox_remove(&id).await;
                return true;
            }
            Err(err) => {
                eprintln!("warning: inbox entry {id} was refused by an onion policy: {err:?}");
                return false;
            }
        };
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

/// Keeps every open conversation's inbox moving, driven by the conversations
/// themselves.
///
/// 为什么：消费不欠任何连接。一条消息等待被取走，从它进入文档起就是事实，
/// 与哪个屏幕正开着流无关：流断了、屏幕走了、一次没能排上的（agent 正忙），
/// 消费都要继续。所以每次有 agent 打开，这里就地试一遍；此后的消息由持久化
/// 模块的 `ride-std::persist::event` 说 `inbox_waiting`，直接叫那一遍。没有定时
/// 器，没有空转的扫描：文档不动，就没有事情要发生。
///
/// 冷 agent 不为订阅而打开：这里只走已打开的。
pub(crate) fn serve_inboxes(workspace: Arc<Ride>) {
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut changes = workspace.changes.subscribe();
        let mut taken_in: HashSet<String> = HashSet::new();
        take_in_opened(&workspace, &mut taken_in).await;
        loop {
            match changes.recv().await {
                Ok(_) => take_in_opened(&workspace, &mut taken_in).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    }));
}

/// Takes in what every agent opened since the last look already holds.
///
/// What wakes a later pass is the persistence module's `inbox_waiting`, so this
/// covers the one case no event can: a message written before the runtime
/// stood — a daemon restarting over a document a client wrote to, an agent
/// opened with an inbox its last run left.
///
/// Each agent is looked at once, not once per change: the `changes` stream
/// carries every row a listing re-reads, and an inbox walk per row would read
/// an inbox already emptied. Ids no runtime answers for any more are forgotten,
/// so a directory made again under a deleted agent's name is walked again.
async fn take_in_opened(workspace: &Arc<Ride>, taken_in: &mut HashSet<String>) {
    let opened = workspace.opened().await;
    taken_in.retain(|id| opened.iter().any(|agent| agent.id() == id));
    for agent in opened {
        let id = agent.id().to_string();
        if !taken_in.insert(id.clone()) {
            continue;
        }
        consume_inbox(workspace, &id, &agent).await;
    }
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
