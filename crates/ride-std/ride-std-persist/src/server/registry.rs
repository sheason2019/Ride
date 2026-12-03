//! Every opened conversation this instance holds, its writer, and the watches
//! that keep the workspace told.

use super::watchers;
use crate::doc::Conversation;
use crate::persist::{Persister, conversation_dir, read_doc, start_persisting};
use crate::wire::Failure;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

/// One agent's conversation as this instance holds it open.
pub(crate) struct Opened {
    pub(crate) agent_id: String,
    pub(crate) conversation: Conversation,
    pub(crate) persister: Persister,
    pub(crate) home: PathBuf,
    /// The watches telling the workspace what this conversation did. Dropping
    /// the open ends them: a `Close` releases the document and its readers at
    /// once instead of leaving a task behind for the instance's life.
    _watches: watchers::Watches,
}

static OPEN: LazyLock<Mutex<HashMap<String, Arc<Opened>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn get(agent_id: &str) -> Option<Arc<Opened>> {
    OPEN.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
}

fn ids() -> Vec<String> {
    OPEN.lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect()
}

/// Removes an agent's conversation from the table. Its writer ends with the
/// last handle, which the map held.
pub(crate) fn remove(agent_id: &str) {
    OPEN.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
}

/// Opens `agent_id`'s conversation under `home`, or answers the one already
/// open. A reader's open never clears a busy state; an owner's open does.
pub(crate) async fn open(
    agent_id: &str,
    home: &str,
    clear_writing: bool,
) -> Result<Arc<Opened>, Failure> {
    if let Some(held) = get(agent_id) {
        if clear_writing {
            let _ = held.conversation.clear_writing();
        }
        return Ok(held);
    }
    let home = PathBuf::from(home);
    let dir = conversation_dir(&home);
    std::fs::create_dir_all(&dir)
        .map_err(|err| Failure::new("io", format!("{}: {err}", dir.display())))?;
    let doc = read_doc(&dir).map_err(|err| Failure::new("corrupt", err))?;
    let conversation = Conversation::from_doc(doc);
    let persister = start_persisting(conversation.document(), dir);
    if clear_writing {
        // The watch is attached before this cleanup, so the commit that drops
        // a dead process's leftover draft is scheduled for the snapshot too.
        conversation
            .clear_writing()
            .map_err(|err| Failure::new("corrupt", err))?;
    }
    let opened = Arc::new(Opened {
        agent_id: agent_id.to_string(),
        _watches: watchers::watch(agent_id, &conversation),
        conversation,
        persister,
        home,
    });
    OPEN.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(agent_id.to_string(), opened.clone());
    Ok(opened)
}

/// The conversation a request names: one nobody opened is refused, because
/// opening one belongs to the workspace, which knows where an agent lives.
pub(crate) fn opened(agent_id: &str) -> Result<Arc<Opened>, Failure> {
    get(agent_id).ok_or_else(|| Failure::new("unopened", format!("agent `{agent_id}` is not open")))
}

/// Every opened conversation's snapshot, flushed: what a teardown owes the
/// disk before its successor opens.
pub(crate) async fn flush_all() {
    let all: Vec<Arc<Opened>> = ids().into_iter().filter_map(|id| get(&id)).collect();
    for held in all {
        held.persister.persisted().await;
    }
}
