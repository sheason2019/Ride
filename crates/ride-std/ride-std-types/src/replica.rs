use crate::bindings;
use crate::view::{AgentState, ConversationMove, ConversationSnapshot, MessageDraft, PromptView};
use ride_kernel::Bus;
use tokio::sync::mpsc;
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
#[derive(Clone)]
enum ReplicaSource {
    Live { bus: Bus, agent_id: String },
    Fixture { rows: Vec<PromptView> },
}
#[derive(Clone)]
pub struct ReplicaHandle {
    source: ReplicaSource,
    doc_id: u64,
    row_count: usize,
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
            row_count: rows.len(),
            state_label,
            is_busy,
            inbox,
            source: ReplicaSource::Fixture { rows },
        }
    }
    pub fn set_fixture_state(&mut self, state: Option<AgentState>) {
        if matches!(self.source, ReplicaSource::Fixture { .. }) {
            let (label, busy) = fixture_labels(&state);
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
    pub fn state_label(&self) -> Option<&str> {
        self.state_label.as_deref()
    }
    pub fn is_busy(&self) -> bool {
        self.is_busy
    }
    pub fn inbox(&self) -> &[MessageDraft] {
        &self.inbox
    }
    /// The row at `index`, read from the engine as asked: what it answers is
    /// what a screen draws, and nothing here keeps it.
    pub fn prompt_at(&self, index: usize) -> Option<PromptView> {
        match &self.source {
            ReplicaSource::Fixture { rows } => rows.get(index).cloned(),
            ReplicaSource::Live { bus, agent_id } => fetch_prompt(bus, agent_id, index),
        }
    }
}
/// The copy of the conversation a step's snapshot describes, for the rows a
/// screen reads out of it; none when no conversation is selected. The step's
/// move is passed on as it came, before anything else: the screen is told
/// what moved whether or not a copy stands here.
pub(crate) fn conversation_replica(
    bus: &Bus,
    moves: &mpsc::UnboundedSender<ConversationMove>,
    snapshot: Option<ConversationSnapshot>,
    moved: ConversationMove,
) -> Option<ReplicaHandle> {
    let _ = moves.send(moved);
    let s = snapshot?;
    Some(ReplicaHandle {
        source: ReplicaSource::Live {
            bus: bus.clone(),
            agent_id: s.agent_id,
        },
        doc_id: s.doc_id,
        row_count: s.row_count as usize,
        state_label: s.state_label,
        is_busy: s.is_busy,
        inbox: s.inbox,
    })
}
