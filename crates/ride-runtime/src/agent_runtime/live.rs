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
use crate::slash::Command;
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
/// The commands a client offers, written by the daemon: the agent's live
/// state and what can be done to it travel together.
pub const COMMANDS: &str = "commands";
/// What the running batch's calls returned, by call id.
pub const RETURNED: &str = "returned";
/// When the calls now running began, by call id.
pub const TOOL_STARTED: &str = "tool_started";
/// The calls printing now, by call id: each one's output is a key of its own.
pub const TOOL_OUTPUT: &str = "tool_output";
/// The work the agent handed off and has not seen end, oldest first.
pub const TASKS: &str = "tasks";

/// How often what a running tool prints goes out: often enough to read,
/// rarely enough that the whole of it is not sent per chunk.
const STREAM: Duration = Duration::from_millis(80);

/// What one running tool has printed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Work the agent delegated to something that runs on its own: a command or
/// a sub-agent. The task lives in the live store for as long as it runs; its
/// result is the record its call leaves in the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegateTask {
    pub id: String,
    /// `bash` or `sub_agent`.
    pub kind: String,
    /// The command, or the sub-agent's name.
    pub label: String,
    pub since: DateTime<Utc>,
    /// The sub-agent, when the task runs on one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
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
    /// The commands a client offers. The daemon writes them; the runtime
    /// only reads them back.
    #[serde(default)]
    pub commands: Vec<Command>,
    pub returned: BTreeMap<String, ToolResult>,
    pub tool_started: BTreeMap<String, DateTime<Utc>>,
    pub tool_output: BTreeMap<String, ToolOutput>,
    pub tasks: Vec<DelegateTask>,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            status: Status::Idle,
            model: None,
            effort: None,
            waiting: None,
            commands: Vec::new(),
            returned: BTreeMap::new(),
            tool_started: BTreeMap::new(),
            tool_output: BTreeMap::new(),
            tasks: Vec::new(),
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
        if let Some(commands) = parse(store, COMMANDS) {
            state.commands = commands;
        }
        if let Some(returned) = parse(store, RETURNED) {
            state.returned = returned;
        }
        if let Some(tool_started) = parse(store, TOOL_STARTED) {
            state.tool_started = tool_started;
        }
        if let Some(tasks) = parse(store, TASKS) {
            state.tasks = tasks;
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
        set(store, TASKS, &self.tasks);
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
            // The queue's moves are the agent's own, and what a message waits
            // in is the document's inbox: neither is this store's to say.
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
                    self.clear_local_tasks(store);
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
            AgentRuntimeEvent::TaskStarted(task) => {
                self.state.tasks.retain(|held| held.id != task.id);
                self.state.tasks.push(task.clone());
                set(store, TASKS, &self.state.tasks);
            }
            AgentRuntimeEvent::TaskEnded { id } => {
                let held = self.state.tasks.len();
                self.state.tasks.retain(|task| task.id != *id);
                if self.state.tasks.len() != held {
                    set(store, TASKS, &self.state.tasks);
                }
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

    /// Drops the tasks that ended with the turn: commands run in it, never a
    /// sub-agent, which goes on after the turn that delegated it.
    fn clear_local_tasks(&mut self, store: &EphemeralStore) {
        let held = self.state.tasks.len();
        self.state.tasks.retain(|task| task.kind != "bash");
        if self.state.tasks.len() != held {
            set(store, TASKS, &self.state.tasks);
        }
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
        if !self.state.tasks.is_empty() {
            self.state.tasks.clear();
            set(store, TASKS, &self.state.tasks);
        }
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

    /// Whether it asks for anything at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.status.is_none() && self.model.is_none() && self.effort.is_none()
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
        // The queue's moves name the agent's own facts, and the inbox is the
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
