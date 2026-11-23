//! The conversation replica a screen draws: what one document is, which rows
//! moved, and where a read comes from.
//!
//! The rows live inside `ride_std.wasm` (a Loro CRDT); a [`ReplicaHandle`] is
//! the lazy viewport projection over them — a frame asks for the rows on
//! screen, and each is projected once and cached. [`conversation_replica`] is
//! the one place a snapshot becomes a handle, so the cache invalidation and
//! the move notification cannot drift apart.

use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use super::format::{is_busy, state_label};
use crate::client::PromptLoad;
use crate::client::prompt::{
    PromptCache, PromptCaches, fetch_prompt_async, read_prompt, try_read_prompt,
};
use crate::std_bindings::exports::ride::std::session_stream::ConversationSnapshot;
use crate::view::{AgentState, MessageDraft, PromptView};
use ride_kernel::Bus;

#[derive(Clone)]
enum ReplicaSource {
    Live {
        bus: Bus,
        agent_id: String,
        ready: tokio::sync::watch::Sender<u64>,
    },
    Fixture {
        rows: Vec<PromptView>,
    },
}

/// A move in the conversation a screen draws: which rows moved, or the live
/// state beside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationMove {
    Rows {
        row_count: usize,
        writing_id: Option<String>,
    },
    State,
}

/// Lightweight handle to a conversation's Loro CRDT `Replica` living inside
/// `ride_std.wasm`, supporting $O(1)$ lazy viewport projection via
/// [`ReplicaHandle::prompt_at`].
#[derive(Clone)]
pub struct ReplicaHandle {
    source: ReplicaSource,
    doc_id: u64,
    cache: Arc<Mutex<PromptCache>>,
    row_count: usize,
    writing_id: Option<String>,
    state: Option<AgentState>,
    inbox: Vec<MessageDraft>,
}

impl ReplicaHandle {
    /// A conversation held in memory, for screens and their tests: the rows
    /// are already projected, so nothing has to be asked of the Wasm module.
    pub fn fixture_of(
        rows: Vec<PromptView>,
        state: Option<AgentState>,
        inbox: Vec<MessageDraft>,
    ) -> Self {
        Self {
            doc_id: 0,
            cache: Arc::default(),
            row_count: rows.len(),
            writing_id: None,
            state,
            inbox,
            source: ReplicaSource::Fixture { rows },
        }
    }

    /// Updates the run state of an in-memory fixture.
    pub fn set_fixture_state(&mut self, state: Option<AgentState>) {
        if matches!(self.source, ReplicaSource::Fixture { .. }) {
            self.state = state;
        }
    }

    pub fn doc_id(&self) -> u64 {
        self.doc_id
    }

    pub fn row_len(&self) -> usize {
        self.row_count
    }

    pub fn started(&self) -> bool {
        self.row_count > 0
    }

    pub fn writing_id(&self) -> Option<&str> {
        self.writing_id.as_deref()
    }

    pub fn state(&self) -> Option<&AgentState> {
        self.state.as_ref()
    }

    pub fn state_label(&self) -> Option<&'static str> {
        self.state.as_ref().map(state_label)
    }

    pub fn is_busy(&self) -> bool {
        self.state.as_ref().is_some_and(is_busy)
    }

    pub fn interrupted(&self) -> bool {
        matches!(self.state, Some(AgentState::Interrupted))
    }

    pub fn failed(&self) -> Option<&str> {
        match &self.state {
            Some(AgentState::Failed(message)) => Some(message),
            _ => None,
        }
    }

    pub fn inbox(&self) -> &[MessageDraft] {
        &self.inbox
    }

    /// The agent this handle speaks for, when it is a live conversation.
    pub fn agent_id(&self) -> Option<&str> {
        match &self.source {
            ReplicaSource::Live { agent_id, .. } => Some(agent_id),
            ReplicaSource::Fixture { .. } => None,
        }
    }

    /// The projected row at `index`: from this client's cache when it holds
    /// the document, and from `ride_std.wasm` once otherwise.
    pub fn prompt_at(&self, index: usize) -> Option<PromptView> {
        match &self.source {
            ReplicaSource::Fixture { rows } => rows.get(index).cloned(),
            ReplicaSource::Live { bus, agent_id, .. } => {
                read_prompt(bus, &self.cache, Some(self.doc_id), agent_id, index)
            }
        }
    }

    /// The non-blocking read a frame takes: a cache hit is ready at once, a
    /// miss schedules the row and wakes `prompt_ready` when it lands.
    pub fn try_prompt_at(&self, index: usize) -> PromptLoad {
        match &self.source {
            ReplicaSource::Fixture { rows } => PromptLoad::Ready(rows.get(index).cloned()),
            ReplicaSource::Live {
                bus,
                agent_id,
                ready,
            } => try_read_prompt(bus, &self.cache, ready, self.doc_id, agent_id, index),
        }
    }
}

/// The replica a conversation snapshot stands for: its cache invalidated,
/// its tail row asked for ahead of the frame that wants it, and the move the
/// screens hear of sent on the way. None when no conversation is open.
pub(super) async fn conversation_replica(
    bus: &Bus,
    caches: &PromptCaches,
    ready: &tokio::sync::watch::Sender<u64>,
    moves: &mpsc::UnboundedSender<ConversationMove>,
    previous: &mut Option<(usize, Option<String>, Option<AgentState>)>,
    snapshot: Option<ConversationSnapshot>,
) -> Option<ReplicaHandle> {
    let s = snapshot?;
    let cache = caches
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(s.agent_id.clone())
        .or_default()
        .clone();
    // The row a streaming screen draws is the last one, and it is fetched
    // while the cache as it stands still answers: the await never leaves a
    // frame a read that blocks on this bus, and the refresh — forget the
    // moved rows, keep the fetched tail — lands under one lock.
    let tail = if s.row_count > 0 {
        fetch_prompt_async(bus, &s.agent_id, s.row_count as usize - 1).await
    } else {
        None
    };
    {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.invalidate(s.doc_id, s.row_count as usize);
        if let Some(view) = tail {
            cache.put(s.doc_id, s.row_count as usize - 1, Some(view));
        }
    }
    let handle = ReplicaHandle {
        source: ReplicaSource::Live {
            bus: bus.clone(),
            agent_id: s.agent_id.clone(),
            ready: ready.clone(),
        },
        doc_id: s.doc_id,
        cache,
        row_count: s.row_count as usize,
        writing_id: s.writing_id.clone(),
        state: s.state.clone(),
        inbox: s.inbox.clone(),
    };
    let current = (
        handle.row_count,
        handle.writing_id.clone(),
        handle.state.clone(),
    );
    let rows_moved = previous
        .as_ref()
        .is_none_or(|(rows, writing, _)| *rows != current.0 || *writing != current.1);
    let state_moved = previous
        .as_ref()
        .is_none_or(|(_, _, state)| *state != current.2);
    if rows_moved || current.1.is_some() {
        let _ = moves.send(ConversationMove::Rows {
            row_count: current.0,
            writing_id: current.1.clone(),
        });
    }
    if state_moved || (!rows_moved && current.1.is_none()) {
        let _ = moves.send(ConversationMove::State);
    }
    *previous = Some(current);
    Some(handle)
}
