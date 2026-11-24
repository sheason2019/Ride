use crate::bindings;
use crate::view::{AgentState, ConversationSnapshot, MessageDraft, PromptView};
use ride_kernel::Bus;
use ride_kernel::wasm::wasm_executor;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};
#[derive(Debug, Clone, PartialEq)]
pub enum PromptLoad {
    Ready(Option<PromptView>),
    Pending,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationMove {
    Rows {
        row_count: usize,
        writing_id: Option<String>,
    },
    State,
}
pub(crate) type PromptCaches = Arc<Mutex<HashMap<String, Arc<Mutex<PromptCache>>>>>;
#[derive(Default)]
pub(crate) struct PromptCache {
    doc_id: Option<u64>,
    slots: Vec<Option<Option<PromptView>>>,
    live: BTreeSet<usize>,
    in_flight: BTreeSet<(u64, usize)>,
}
impl PromptCache {
    fn get(&self, doc_id: u64, index: usize) -> Option<Option<PromptView>> {
        (self.doc_id == Some(doc_id))
            .then(|| self.slots.get(index).cloned().flatten())
            .flatten()
    }
    pub(crate) fn evict(&mut self, index: usize) {
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = None;
        }
        self.live.remove(&index);
    }
    fn put(&mut self, doc_id: u64, index: usize, view: Option<PromptView>) {
        if self.doc_id != Some(doc_id) {
            *self = Self::default();
            self.doc_id = Some(doc_id);
        }
        if self.slots.len() <= index {
            self.slots.resize(index + 1, None);
        }
        match &view {
            Some(v) if !settled(v) => {
                self.live.insert(index);
            }
            _ => {
                self.live.remove(&index);
            }
        }
        self.slots[index] = Some(view);
    }
    fn invalidate(&mut self, doc_id: u64, row_count: usize) {
        if self.doc_id != Some(doc_id) || self.slots.len() > row_count {
            *self = Self::default();
            self.doc_id = Some(doc_id);
            self.slots = vec![None; row_count];
            return;
        }
        let previous = self.slots.len();
        self.slots.resize(row_count, None);
        let from = if row_count > previous {
            previous.saturating_sub(1)
        } else {
            row_count.saturating_sub(1)
        };
        for slot in &mut self.slots[from.min(row_count)..] {
            *slot = None;
        }
        for index in std::mem::take(&mut self.live) {
            if index < row_count {
                self.slots[index] = None;
            }
        }
        self.in_flight.clear();
    }
}
fn settled(view: &PromptView) -> bool {
    use crate::view::{ChatPart, PromptStatus, ToolStatus};
    view.status != PromptStatus::Streaming
        && view
            .parts
            .iter()
            .all(|part| !matches!(part, ChatPart::Tool(tool) if tool.status == ToolStatus::Running))
}
pub(crate) async fn fetch_prompt_async(
    bus: &Bus,
    agent_id: &str,
    index: usize,
) -> Option<PromptView> {
    bindings::prompt_at(bus, agent_id.to_string(), index as u64)
        .await
        .ok()
        .flatten()
}
pub(crate) fn fetch_prompt(bus: &Bus, agent_id: &str, index: usize) -> Option<PromptView> {
    crate::block_on_here(fetch_prompt_async(bus, agent_id, index))
}
pub(crate) fn read_prompt(
    bus: &Bus,
    cache: &Arc<Mutex<PromptCache>>,
    doc_id: Option<u64>,
    agent_id: &str,
    index: usize,
) -> Option<PromptView> {
    let (document, cached) = {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let document = doc_id.or(guard.doc_id);
        (document, document.and_then(|doc| guard.get(doc, index)))
    };
    if let Some(cached) = cached {
        return cached;
    }
    let view = fetch_prompt(bus, agent_id, index);
    if let Some(doc) = document {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(doc, index, view.clone());
    }
    view
}
pub(crate) fn try_read_prompt(
    bus: &Bus,
    cache: &Arc<Mutex<PromptCache>>,
    ready: &watch::Sender<u64>,
    doc_id: u64,
    agent_id: &str,
    index: usize,
) -> PromptLoad {
    let should_spawn = {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(doc_id, index) {
            return PromptLoad::Ready(hit);
        }
        guard.in_flight.insert((doc_id, index))
    };
    if should_spawn {
        let bus = bus.clone();
        let cache = cache.clone();
        let ready = ready.clone();
        let agent_id = agent_id.to_string();
        drop(wasm_executor().spawn(async move {
            let view = fetch_prompt_async(&bus, &agent_id, index).await;
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.in_flight.remove(&(doc_id, index));
            if guard.doc_id == Some(doc_id) || guard.doc_id.is_none() {
                guard.put(doc_id, index, view);
            }
            drop(guard);
            ready.send_modify(|n| *n = n.wrapping_add(1));
        }));
    }
    PromptLoad::Pending
}
#[derive(Clone)]
enum ReplicaSource {
    Live {
        bus: Bus,
        agent_id: String,
        ready: watch::Sender<u64>,
    },
    Fixture {
        rows: Vec<PromptView>,
    },
}
#[derive(Clone)]
pub struct ReplicaHandle {
    source: ReplicaSource,
    doc_id: u64,
    cache: Arc<Mutex<PromptCache>>,
    row_count: usize,
    writing_id: Option<String>,
    state: Option<AgentState>,
    state_label: Option<String>,
    is_busy: bool,
    inbox: Vec<MessageDraft>,
}
fn fixture_labels(state: &Option<AgentState>) -> (Option<String>, bool) {
    let label = state.as_ref().map(|state| match state {
        AgentState::Idle => "idle",
        AgentState::Answering => "answering",
        AgentState::Compacting => "compacting",
        AgentState::Interrupted => "interrupted",
        AgentState::Failed(_) => "failed",
    });
    let busy = matches!(state, Some(AgentState::Answering | AgentState::Compacting));
    (label.map(str::to_string), busy)
}
impl ReplicaHandle {
    pub fn fixture_of(
        rows: Vec<PromptView>,
        state: Option<AgentState>,
        inbox: Vec<MessageDraft>,
    ) -> Self {
        let (state_label, is_busy) = fixture_labels(&state);
        Self {
            doc_id: 0,
            cache: Arc::default(),
            row_count: rows.len(),
            writing_id: None,
            state,
            state_label,
            is_busy,
            inbox,
            source: ReplicaSource::Fixture { rows },
        }
    }
    pub fn set_fixture_state(&mut self, state: Option<AgentState>) {
        if matches!(self.source, ReplicaSource::Fixture { .. }) {
            let (label, busy) = fixture_labels(&state);
            self.state = state;
            self.state_label = label;
            self.is_busy = busy;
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
    pub fn state_label(&self) -> Option<&str> {
        self.state_label.as_deref()
    }
    pub fn is_busy(&self) -> bool {
        self.is_busy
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
    pub fn agent_id(&self) -> Option<&str> {
        match &self.source {
            ReplicaSource::Live { agent_id, .. } => Some(agent_id),
            ReplicaSource::Fixture { .. } => None,
        }
    }
    pub fn prompt_at(&self, index: usize) -> Option<PromptView> {
        match &self.source {
            ReplicaSource::Fixture { rows } => rows.get(index).cloned(),
            ReplicaSource::Live { bus, agent_id, .. } => {
                read_prompt(bus, &self.cache, Some(self.doc_id), agent_id, index)
            }
        }
    }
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
pub(crate) async fn conversation_replica(
    bus: &Bus,
    caches: &PromptCaches,
    ready: &watch::Sender<u64>,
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
        state_label: s.state_label.clone(),
        is_busy: s.is_busy,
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
