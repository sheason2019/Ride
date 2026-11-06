//! What an agent is doing right now, as its document's ephemeral store keeps
//! it: the question a run waits on.
//!
//! None of this is persisted. A client reads the whole store when it
//! connects and then whatever changes; the durable half of the agent — its
//! conversation, the answer being written, what a running tool printed and
//! the state a run reached — is the document itself. A tool's output is the
//! result record its call opened: it is written there as the call runs, so a
//! screen draws a call that has not answered from the conversation, and
//! nothing beside it says what is running.

use super::AgentRuntimeEvent;
use loro::awareness::EphemeralStore;
use ride_agent::Status;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The question the run waits on, when one does: its id.
pub const WAITING: &str = "waiting";

/// A tool call running now, as the document keeps it: the result record that
/// has not answered yet, with what it has printed. A screen draws the card of
/// a call that has not answered from this, and the settled record once it
/// has — both are the conversation's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningCall {
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub stdout: String,
    pub stderr: String,
}

/// The live state of one agent: what its ephemeral store holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    /// The question the run waits on, when one does. What it asked is in
    /// the row that made the call; only the id is live.
    pub waiting: Option<String>,
}

impl LiveState {
    /// The state held by `store`, as a client reads it.
    pub fn read(store: &EphemeralStore) -> Self {
        Self {
            waiting: parse(store, WAITING),
        }
    }

    /// Writes the whole state into `store`.
    pub fn publish(&self, store: &EphemeralStore) {
        set(store, WAITING, &self.waiting);
    }
}

/// The runtime's half: keeps the state as the events move it, and writes
/// what moved into the store.
pub(crate) struct Live {
    state: LiveState,
}

impl Live {
    pub(crate) fn new(state: LiveState) -> Self {
        Self { state }
    }

    /// Writes the whole state, so a client connecting now has all of it.
    pub(crate) fn publish(&self, store: &EphemeralStore) {
        self.state.publish(store);
    }

    pub(crate) fn apply(&mut self, event: &AgentRuntimeEvent, store: &EphemeralStore) {
        match event {
            AgentRuntimeEvent::Question(question) => {
                self.state.waiting = Some(question.id.clone());
                set(store, WAITING, &self.state.waiting);
            }
            AgentRuntimeEvent::QuestionDone { id } => {
                if self.state.waiting.as_deref() == Some(id.as_str()) {
                    self.state.waiting = None;
                    set(store, WAITING, &self.state.waiting);
                }
            }
            // Everything else is the document's: what a run reaches, what a
            // tool prints, what joined the conversation and what waits in its
            // inbox are all written where every side reads them.
            _ => {}
        }
    }

    /// The projector fell behind and lost events. The question waiting is
    /// rewritten from the agent itself — the authority the lost events only
    /// told of — for the event that moved it cannot be waited on to come
    /// again.
    pub(crate) fn lost(
        &mut self,
        store: &EphemeralStore,
        _status: Status,
        waiting: Option<String>,
    ) {
        if self.state.waiting != waiting {
            self.state.waiting = waiting;
            set(store, WAITING, &self.state.waiting);
        }
    }
}

fn set<T: Serialize>(store: &EphemeralStore, key: &str, value: &T) {
    if let Ok(value) = serde_json::to_value(value) {
        store.set(key, loro::LoroValue::from(value));
    }
}

fn parse<T: DeserializeOwned>(store: &EphemeralStore, key: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::from(store.get(key)?)).ok()
}

#[cfg(test)]
mod tests {
    use super::super::InboxItem;
    use super::*;

    fn store() -> EphemeralStore {
        EphemeralStore::new(i64::MAX / 2)
    }

    #[test]
    fn state_survives_a_round_trip_through_the_store() {
        let store = store();
        let mut live = Live::new(LiveState::default());
        live.apply(&AgentRuntimeEvent::Status(Status::Answering), &store);
        // What the agent is handed names its own facts, and the inbox is the
        // document's: neither is this store's to hold.
        live.apply(
            &AgentRuntimeEvent::Queued(InboxItem::Prompt(vec![])),
            &store,
        );
        let read = LiveState::read(&store);
        // The state is the document's, so the store says nothing of it.
        assert_eq!(read.waiting, None);
    }

    #[test]
    fn the_question_a_run_waits_on_is_the_stores_own() {
        let store = store();
        let mut live = Live::new(LiveState::default());
        live.apply(
            &AgentRuntimeEvent::Question(crate::ask::UserQuestion {
                id: "q1".into(),
                agent_id: "main".into(),
                questions: Vec::new(),
            }),
            &store,
        );
        assert_eq!(LiveState::read(&store).waiting.as_deref(), Some("q1"));
        live.apply(&AgentRuntimeEvent::QuestionDone { id: "q1".into() }, &store);
        assert_eq!(LiveState::read(&store).waiting, None);
    }
}
