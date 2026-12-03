//! One agent's inbox: the turns a client or a bundle left it, and the pass that
//! takes them in.
//!
//! The pass is driven by the conversations themselves — every opened agent is
//! walked once when it opens, and the persistence module's `inbox_waiting`
//! calls it again — so a message reaches its agent whether or not any screen is
//! reading.
//!
//! Why the guards are here at all: taking a turn in is neither a stream's
//! business nor the pass's own, it is the conversation's. Two writes can wake
//! the same pass — a client's append and the take-in's own mark — and neither
//! waits for the other.
//!
//! - this sentinel keeps two passes of the same agent from running at once. A
//!   pass that starts while another of the same agent is mid-walk would read the
//!   same entries before the first marked them taken, and hand them over twice.
//   A pass that arrives while another runs skips its round; the change that
//!   follows brings it back.
//! - the taken mark keeps one entry from being taken in twice across passes
//!   that do not overlap.

use crate::agents::Agents;
use crate::ride::std_provider::types::{ContentBlock, ImageSource, Role};
use crate::turn::{AgentRuntime, InboxItem};
use base64::Engine;
use std::collections::HashSet;
use std::sync::Arc;

/// The set of agents a pass is walking right now.
static CONSUMING: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
    std::sync::OnceLock::new();

/// Lets go of the agent a pass was walking when the pass ends, however it ends.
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

/// Puts the agent's name in [`CONSUMING`] if no pass of theirs is walking now,
/// and tells whether it went in.
fn claim_consuming(agent_id: &str) -> bool {
    let consuming = CONSUMING.get_or_init(|| std::sync::Mutex::new(HashSet::new()));
    consuming
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(agent_id.to_string())
}

/// Takes one agent's inbox in. An entry the agent will not take stays where it
/// is, waiting for the next pass.
pub(crate) async fn consume(agents: &Arc<Agents>, agent_id: &str) {
    let Some(agent) = agents.opened_agent(agent_id).await else {
        return;
    };
    consume_with(agents, agent_id, &agent).await;
}

async fn consume_with(agents: &Arc<Agents>, agent_id: &str, agent: &Arc<AgentRuntime>) {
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
        if !take_in(agents, agent_id, agent, &entry).await {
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

/// Takes `entry` in: the message reaches the agent's own inbox under the id the
/// document holds it by, so the take-in and the entry tell of one message. False
/// when it could not be taken in, and the pass stops where it stands.
async fn take_in(
    agents: &Arc<Agents>,
    agent_id: &str,
    agent: &Arc<AgentRuntime>,
    entry: &crate::doc::InboxEntry,
) -> bool {
    let id = entry.id.to_string();
    if let Err(err) = check_images(&entry.content) {
        eprintln!("warning: inbox entry {id} of {agent_id} did not read: {err}");
        let _ = agent.history().inbox_remove(&id).await;
        return true;
    }
    if entry.role != Role::User {
        eprintln!(
            "warning: inbox entry {id} of {agent_id} asks as {:?}",
            entry.role
        );
        let _ = agent.history().inbox_remove(&id).await;
        return true;
    }
    let content = agents
        .media()
        .externalize(agent_id, entry.content.clone())
        .await;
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
    crate::turn::media::normalize_ingest_extra(&mut extra, crate::turn::media::now_rfc3339());
    let taken = if entry.notification {
        agent.notify(InboxItem::Prompt(content), extra).await
    } else {
        agent
            .send_as(InboxItem::Prompt(content), extra, entry.id)
            .await
    };
    match taken {
        // Taken in: the entry waits for the `TookIn` its send brings, and that
        // event is the write that takes it out — once the turn is a record,
        // which is what the mark on the entry is for.
        Ok(_) => true,
        Err(err) => {
            eprintln!("warning: inbox entry {id} of {agent_id} was not taken in: {err}");
            false
        }
    }
}

/// Keeps every open conversation's inbox moving, driven by the conversations
/// themselves: every agent that opens is walked once here, and the persistence
/// module's `inbox_waiting` names the rest as they arrive. There is no timer and
/// no idle scan: a document that does not move has nothing to do.
pub(crate) fn serve(agents: Arc<Agents>) {
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut changes = agents.changes().subscribe();
        let mut taken_in: HashSet<String> = HashSet::new();
        take_in_opened(&agents, &mut taken_in).await;
        loop {
            match changes.recv().await {
                Ok(_) => take_in_opened(&agents, &mut taken_in).await,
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
async fn take_in_opened(agents: &Arc<Agents>, taken_in: &mut HashSet<String>) {
    let opened = agents.opened().await;
    taken_in.retain(|id| opened.iter().any(|agent| agent.id() == id));
    for agent in opened {
        let id = agent.id().to_string();
        if !taken_in.insert(id.clone()) {
            continue;
        }
        consume_with(agents, &id, &agent).await;
    }
}

/// An attached image must be base64 that decodes, under a MIME type.
fn check_images(content: &[ContentBlock]) -> Result<(), String> {
    for (i, block) in content.iter().enumerate() {
        let ContentBlock::Image(ImageSource::Base64(image)) = block else {
            continue;
        };
        let media_type = image.media_type.trim();
        if media_type.is_empty() || !media_type.contains('/') {
            return Err(format!(
                "block #{i}: media_type must be a non-empty MIME type, got {media_type:?}"
            ));
        }
        if image.data.is_empty() {
            return Err(format!("block #{i}: empty base64 data"));
        }
        base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|e| format!("block #{i}: invalid base64 ({e})"))?;
    }
    Ok(())
}
