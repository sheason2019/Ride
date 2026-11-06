//! What an agent is doing right now, as its document's ephemeral store keeps
//! it: the status, the question waiting and what its tools did.
//!
//! None of this is persisted. A client reads the whole store when it
//! connects and then whatever changes; the durable half of the agent — its
//! conversation, and the answer being written — is the document itself. The
//! messages waiting to be taken in are the document's too: its inbox holds
//! them, and the live store says nothing of them.
//!
//! What a running tool prints is kept a call to a key: `tool_output` names
//! the calls printing now, and each call's own key holds what it printed, so
//! a chunk rewrites that one call rather than all of them.

use super::AgentRuntimeEvent;
use crate::tools::ToolOutputDelta;
use chrono::{DateTime, Utc};
use loro::awareness::EphemeralStore;
use ride_agent::Status;
use ride_ai::ToolResult;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// The status as it is now: the one field both sides say a state in. A
/// client writes the move it wants (`interrupted`, `compacting`); the agent
/// writes the state it is in.
pub const STATUS: &str = "status";
/// The model the agent runs on, as a client wants the row to say it.
pub const MODEL: &str = "model";
/// How hard that model thinks, as a client wants the row to say it.
pub const EFFORT: &str = "effort";
/// The question the run waits on, when one does: its id.
pub const WAITING: &str = "waiting";
/// What the running batch's calls returned, by call id.
pub const RETURNED: &str = "returned";
/// When the calls now running began, by call id.
pub const TOOL_STARTED: &str = "tool_started";
/// The calls printing now, by call id: each one's output is a key of its own.
pub const TOOL_OUTPUT: &str = "tool_output";

/// How often what a running tool prints goes out: often enough to read,
/// rarely enough that the whole of it is not sent per chunk.
const STREAM: Duration = Duration::from_millis(80);

/// What one running tool has printed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub stdout: String,
    pub stderr: String,
}

/// The live state of one agent: what its ephemeral store holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    pub status: Status,
    /// The model the agent's row names. The daemon writes it so a client
    /// connecting now sees what the agent runs on without asking the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How hard that model thinks; none is the model's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The question the run waits on, when one does. What it asked is in
    /// the row that made the call; only the id is live.
    pub waiting: Option<String>,
    pub returned: BTreeMap<String, ToolResult>,
    pub tool_started: BTreeMap<String, DateTime<Utc>>,
    pub tool_output: BTreeMap<String, ToolOutput>,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            status: Status::Idle,
            model: None,
            effort: None,
            waiting: None,
            returned: BTreeMap::new(),
            tool_started: BTreeMap::new(),
            tool_output: BTreeMap::new(),
        }
    }
}

impl LiveState {
    /// The state held by `store`, as a client reads it.
    pub fn read(store: &EphemeralStore) -> Self {
        let mut state = Self::default();
        if let Some(status) = parse(store, STATUS) {
            state.status = status;
        }
        if let Some(model) = parse(store, MODEL) {
            state.model = Some(model);
        }
        if let Some(effort) = parse(store, EFFORT) {
            state.effort = Some(effort);
        }
        if let Some(waiting) = parse(store, WAITING) {
            state.waiting = Some(waiting);
        }
        if let Some(returned) = parse(store, RETURNED) {
            state.returned = returned;
        }
        if let Some(tool_started) = parse(store, TOOL_STARTED) {
            state.tool_started = tool_started;
        }
        let printing: Vec<String> = parse(store, TOOL_OUTPUT).unwrap_or_default();
        for tool_use_id in printing {
            if let Some(output) = parse(store, &output_key(&tool_use_id)) {
                state.tool_output.insert(tool_use_id, output);
            }
        }
        state
    }

    /// Writes the whole state into `store`.
    pub fn publish(&self, store: &EphemeralStore) {
        set(store, STATUS, &self.status);
        set(store, MODEL, &self.model);
        set(store, EFFORT, &self.effort);
        set(store, WAITING, &self.waiting);
        set(store, RETURNED, &self.returned);
        set(store, TOOL_STARTED, &self.tool_started);
        set(store, TOOL_OUTPUT, &printing(&self.tool_output));
        for (tool_use_id, output) in &self.tool_output {
            set(store, &output_key(tool_use_id), output);
        }
    }
}

/// The runtime's half: keeps the state as the events move it, and writes
/// what moved into the store.
pub(crate) struct Live {
    state: LiveState,
    /// What the tools printed that has not gone out yet, by call id.
    tool_dirty: BTreeSet<String>,
    tool_at: Instant,
}

impl Live {
    pub(crate) fn new(state: LiveState) -> Self {
        Self {
            state,
            tool_dirty: BTreeSet::new(),
            tool_at: Instant::now(),
        }
    }

    /// Writes the whole state, so a client connecting now has all of it.
    pub(crate) fn publish(&self, store: &EphemeralStore) {
        self.state.publish(store);
    }

    pub(crate) fn apply(&mut self, event: &AgentRuntimeEvent, store: &EphemeralStore) {
        match event {
            // What the agent is handed and what it takes in are the agent's
            // own, and what a message waits in is the document's inbox:
            // neither is this store's to say.
            AgentRuntimeEvent::Queued(_) | AgentRuntimeEvent::TookIn(_) => {}
            AgentRuntimeEvent::Withdrew(_) => {}
            AgentRuntimeEvent::ToolOutputDelta { tool_use_id, delta } => {
                let output = self
                    .state
                    .tool_output
                    .entry(tool_use_id.clone())
                    .or_default();
                match delta {
                    ToolOutputDelta::Stdout(chunk) => output.stdout.push_str(chunk),
                    ToolOutputDelta::Stderr(chunk) => output.stderr.push_str(chunk),
                }
                self.tool_dirty.insert(tool_use_id.clone());
                if self.tool_at.elapsed() >= STREAM {
                    self.flush_tools(store, false);
                }
            }
            AgentRuntimeEvent::ToolStarted { tool_use_id, at } => {
                self.state.tool_started.insert(tool_use_id.clone(), *at);
                set(store, TOOL_STARTED, &self.state.tool_started);
            }
            AgentRuntimeEvent::ToolDone(result) => {
                self.state.tool_started.remove(&result.tool_use_id);
                self.state
                    .returned
                    .insert(result.tool_use_id.clone(), result.clone());
                set(store, TOOL_STARTED, &self.state.tool_started);
                set(store, RETURNED, &self.state.returned);
                self.flush_tools(store, true);
            }
            AgentRuntimeEvent::Status(status) => {
                self.state.status = status.clone();
                set(store, STATUS, &self.state.status);
                if !status.is_busy() {
                    self.flush_tools(store, true);
                    self.state.returned.clear();
                    self.state.tool_started.clear();
                    self.clear_tools(store);
                    set(store, RETURNED, &self.state.returned);
                    set(store, TOOL_STARTED, &self.state.tool_started);
                }
            }
            AgentRuntimeEvent::Recorded(_) => {
                // A record joining the conversation ends the turn before it.
                if !self.state.tool_started.is_empty() {
                    self.state.tool_started.clear();
                    set(store, TOOL_STARTED, &self.state.tool_started);
                }
            }
            AgentRuntimeEvent::HeadMoved { .. } => {
                self.state.returned.clear();
                self.state.tool_started.clear();
                self.clear_tools(store);
                set(store, RETURNED, &self.state.returned);
                set(store, TOOL_STARTED, &self.state.tool_started);
            }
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
            // What the answer being written comes to is the document's, not
            // this store's.
            AgentRuntimeEvent::PromptDelta(_) | AgentRuntimeEvent::Thinking { .. } => {}
        }
    }

    /// Sends what the tools printed since it last went out: one key a call,
    /// and the calls printing now when that changed.
    fn flush_tools(&mut self, store: &EphemeralStore, force: bool) {
        if !(force || !self.tool_dirty.is_empty()) {
            return;
        }
        for tool_use_id in std::mem::take(&mut self.tool_dirty) {
            match self.state.tool_output.get(&tool_use_id) {
                Some(output) => set(store, &output_key(&tool_use_id), output),
                None => store.delete(&output_key(&tool_use_id)),
            }
        }
        set(store, TOOL_OUTPUT, &printing(&self.state.tool_output));
        self.tool_at = Instant::now();
    }

    /// Drops what the tools printed, its keys with it.
    fn clear_tools(&mut self, store: &EphemeralStore) {
        for tool_use_id in self.state.tool_output.keys() {
            store.delete(&output_key(tool_use_id));
        }
        self.state.tool_output.clear();
        self.tool_dirty.clear();
        store.delete(TOOL_OUTPUT);
    }

    /// The projector fell behind and lost events: what its tools printed can
    /// no longer be trusted, so it goes until the next call prints again.
    /// The status and the waiting question are rewritten from the agent
    /// itself — the authority the lost events only told of — for the events
    /// that moved them cannot be waited on to come again: a run that ended
    /// in what was missed leaves its busy standing forever otherwise.
    pub(crate) fn lost(&mut self, store: &EphemeralStore, status: Status, waiting: Option<String>) {
        if !self.state.tool_output.is_empty() {
            self.clear_tools(store);
        }
        self.tool_dirty.clear();
        // An end the store never heard would have cleared these with it.
        let busy = status.is_busy();
        self.state.status = status;
        set(store, STATUS, &self.state.status);
        if !busy {
            self.state.returned.clear();
            self.state.tool_started.clear();
            set(store, RETURNED, &self.state.returned);
            set(store, TOOL_STARTED, &self.state.tool_started);
        }
        if self.state.waiting != waiting {
            self.state.waiting = waiting;
            set(store, WAITING, &self.state.waiting);
        }
    }
}

/// The key what one running call prints is kept under.
fn output_key(tool_use_id: &str) -> String {
    format!("{TOOL_OUTPUT}/{tool_use_id}")
}

/// The calls printing now, oldest call id first.
fn printing(output: &BTreeMap<String, ToolOutput>) -> Vec<String> {
    output.keys().cloned().collect()
}

fn set<T: Serialize>(store: &EphemeralStore, key: &str, value: &T) {
    if let Ok(value) = serde_json::to_value(value) {
        store.set(key, loro::LoroValue::from(value));
    }
}

fn parse<T: DeserializeOwned>(store: &EphemeralStore, key: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::from(store.get(key)?)).ok()
}

/// What a client asked of the agent, as the store carries it: the move it
/// named, and the row it wants the agent to have.
///
/// The store is one place a wish is written, and a store's writes carry who
/// wrote them: a state the agent reached is the projector's, and a move is
/// somebody else's. This reads back only the moves — a state read as a wish
/// would have the agent answer its own writing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    /// The move a client named: `interrupted`, `compacting`. None when the
    /// status is a state, or there is none.
    pub status: Option<Status>,
    /// The model the agent's row should name.
    pub model: Option<String>,
    /// How hard that model should think; none is the model's own default.
    pub effort: Option<String>,
}

impl Asked {
    /// What `store` says a client asked for, read once.
    pub(crate) fn read(store: &EphemeralStore) -> Self {
        Self {
            status: match parse(store, STATUS) {
                Some(status @ (Status::Interrupted | Status::Compacting)) => Some(status),
                _ => None,
            },
            model: parse(store, MODEL),
            effort: parse(store, EFFORT),
        }
    }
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
        assert_eq!(read.status, Status::Answering);
        assert_eq!(read.waiting, None);
    }

    #[test]
    fn what_a_tool_prints_is_a_key_of_its_own() {
        let store = store();
        let mut live = Live::new(LiveState::default());
        live.apply(
            &AgentRuntimeEvent::ToolOutputDelta {
                tool_use_id: "c1".into(),
                delta: ToolOutputDelta::Stdout("one".into()),
            },
            &store,
        );
        live.apply(
            &AgentRuntimeEvent::ToolOutputDelta {
                tool_use_id: "c2".into(),
                delta: ToolOutputDelta::Stdout("two".into()),
            },
            &store,
        );
        live.flush_tools(&store, true);
        let read = LiveState::read(&store);
        assert_eq!(read.tool_output.len(), 2);
        assert_eq!(read.tool_output["c1"].stdout, "one");
        assert_eq!(read.tool_output["c2"].stdout, "two");
    }
}
