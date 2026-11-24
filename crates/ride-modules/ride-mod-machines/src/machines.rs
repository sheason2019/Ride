//! The server end of machine tool dispatch (`Machines`), and the wire types
//! that belong to it. These used to live in `ride-std-core`, but no other
//! module ever read them: a dispatch is this bundle's private protocol.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures::stream::{self, BoxStream, Stream, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

use ride_std_core::tools::{Caller, ToolEvent};
use ride_std_core::types::{ContentBlock, ToolOutputDelta};

/// A tool call as it travels to a machine: who runs it, what runs, and what
/// it takes — the input already stripped of the machine URL that chose it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MachineCall {
    pub caller: Caller,
    pub tool: String,
    pub input: Value,
}

/// One dispatch task, with the budget the caller gave it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DispatchRequest {
    pub task_id: String,
    pub call: MachineCall,
    pub timeout_ms: u64,
}

/// What flows over a machine's dispatch feed: a task to run, or its cancel.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchMessage {
    Dispatch(DispatchRequest),
    Cancel { task_id: String },
}

/// A stream of dispatch frames, as the relay carries them.
pub type DispatchStream = BoxStream<'static, DispatchFrame>;

/// One frame of a dispatched call: an output increment, its answer, or the
/// failure that ended it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchFrame {
    OutputDelta(ToolOutputDelta),
    Done(Vec<ContentBlock>),
    Error(String),
}

impl DispatchFrame {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, DispatchFrame::OutputDelta(_))
    }
}

impl From<ToolEvent> for DispatchFrame {
    fn from(event: ToolEvent) -> Self {
        match event {
            ToolEvent::OutputDelta(delta) => DispatchFrame::OutputDelta(delta),
            ToolEvent::Done(Ok(blocks)) => DispatchFrame::Done(blocks),
            ToolEvent::Done(Err(err)) => DispatchFrame::Error(err.to_string()),
        }
    }
}

impl From<DispatchFrame> for ToolEvent {
    fn from(frame: DispatchFrame) -> Self {
        match frame {
            DispatchFrame::OutputDelta(delta) => ToolEvent::OutputDelta(delta),
            DispatchFrame::Done(blocks) => ToolEvent::Done(Ok(blocks)),
            DispatchFrame::Error(message) => ToolEvent::Done(Err(message.into())),
        }
    }
}

/// Reads `<machine>@<connect-id>[:<path>]` as the connection to place a call
/// on and the directory it works in. Everything after the first `:` is the
/// path, so a drive letter or a colon inside one is not a separator.
pub fn parse_machine_url(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let (_, rest) = text
        .split_once('@')
        .ok_or_else(|| format!("`{text}` names no connection: `<machine-code>@<random-id>`"))?;
    let (connection, path) = rest.split_once(':').ok_or_else(|| {
        format!("`{text}` names no directory: `<machine-code>@<random-id>:<path>`")
    })?;
    let connection = connection.trim();
    if connection.is_empty() {
        return Err(format!("`{text}` names no connection after `@`"));
    }
    let path = path.trim();
    if path.is_empty() {
        return Err(format!("`{text}` names no directory after `:`"));
    }
    Ok((connection.to_string(), path.to_string()))
}

pub use DispatchMessage as Message;
pub use DispatchRequest as Request;
pub use MachineCall as Call;

#[derive(Debug, thiserror::Error)]
#[error("no live call with that task id")]
pub struct UnknownTask;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Machine {
    pub machine: String,
    pub os: String,
    pub arch: String,
}

#[derive(Clone, Default)]
pub struct Machines {
    state: Arc<Mutex<Links>>,
}

#[derive(Default)]
struct Links {
    links: HashMap<String, Link>,
    calls: HashMap<String, Owed>,
}

struct Link {
    connect_id: String,
    id: Uuid,
    cwd: String,
    os: String,
    arch: String,
    machine: Option<String>,
    inbox: UnboundedSender<Message>,
}

impl Link {
    fn url(&self) -> String {
        let code = self.machine.as_deref().unwrap_or(&self.connect_id);
        format!("{code}@{}", self.connect_id)
    }
}

struct Owed {
    connect_id: String,
    link: Uuid,
    caller: UnboundedSender<DispatchFrame>,
}

impl Machines {
    pub fn attach(
        &self,
        connect_id: &str,
        machine: Option<&str>,
        cwd: &str,
        os: &str,
        arch: &str,
    ) -> (Attachment, UnboundedReceiver<Message>) {
        let (inbox, rx) = unbounded_channel();
        let link = Link {
            connect_id: connect_id.to_string(),
            id: Uuid::new_v4(),
            cwd: cwd.to_string(),
            os: os.to_string(),
            arch: arch.to_string(),
            machine: machine
                .filter(|machine| !machine.is_empty())
                .map(String::from),
            inbox,
        };
        let attachment = Attachment {
            machines: self.clone(),
            connect_id: connect_id.to_string(),
            link: link.id,
        };
        self.lock().links.insert(connect_id.to_string(), link);
        (attachment, rx)
    }

    pub fn deliver(&self, task_id: &str, frame: DispatchFrame) -> Result<(), UnknownTask> {
        let mut state = self.lock();
        let owed = state.calls.get(task_id).ok_or(UnknownTask)?;
        let terminal = frame.is_terminal();
        let _ = owed.caller.send(frame);
        if terminal {
            state.calls.remove(task_id);
        }
        Ok(())
    }

    pub fn list(&self) -> Vec<Machine> {
        let state = self.lock();
        let mut listed: Vec<Machine> = state
            .links
            .values()
            .map(|link| Machine {
                machine: format!("{}:{}", link.url(), link.cwd),
                os: link.os.clone(),
                arch: link.arch.clone(),
            })
            .collect();
        listed.sort_by(|one, other| one.machine.cmp(&other.machine));
        listed
    }

    pub fn dispatch(&self, name: &str, call: Call, timeout: Duration) -> DispatchStream {
        let task_id = Uuid::new_v4().to_string();
        let request = Message::Dispatch(Request {
            task_id: task_id.clone(),
            call,
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        });
        let mut state = self.lock();
        let Some(link) = find(&state, name).filter(|link| link.inbox.send(request).is_ok()) else {
            let offline = DispatchFrame::Error(format!("machine `{name}` is not online"));
            return stream::iter([offline]).boxed();
        };
        let (caller, frames) = unbounded_channel();
        let owed = Owed {
            connect_id: link.connect_id.clone(),
            link: link.id,
            caller,
        };
        state.calls.insert(task_id.clone(), owed);
        let lease = Lease {
            machines: self.clone(),
            task_id,
        };
        relay(lease, frames, timeout).boxed()
    }

    fn lock(&self) -> MutexGuard<'_, Links> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn find<'a>(state: &'a Links, connect_id: &str) -> Option<&'a Link> {
    state.links.get(connect_id)
}

pub struct Attachment {
    machines: Machines,
    connect_id: String,
    link: Uuid,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let mut state = self.machines.lock();
        if state
            .links
            .get(&self.connect_id)
            .is_some_and(|link| link.id == self.link)
        {
            state.links.remove(&self.connect_id);
        }
        state.calls.retain(|_, owed| {
            let lost = owed.link == self.link;
            if lost {
                let _ = owed
                    .caller
                    .send(DispatchFrame::Error("connection closed".into()));
            }
            !lost
        });
    }
}

struct Lease {
    machines: Machines,
    task_id: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.machines.lock();
        let Some(owed) = state.calls.remove(&self.task_id) else {
            return;
        };
        if let Some(link) = state
            .links
            .get(&owed.connect_id)
            .filter(|link| link.id == owed.link)
        {
            let _ = link.inbox.send(Message::Cancel {
                task_id: self.task_id.clone(),
            });
        }
    }
}

fn relay(
    lease: Lease,
    mut frames: UnboundedReceiver<DispatchFrame>,
    budget: Duration,
) -> impl Stream<Item = DispatchFrame> + Send {
    let started = Instant::now();
    async_stream::stream! {
        let _lease = lease;
        loop {
            let remaining = budget.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                yield DispatchFrame::Error(format!("dispatch timed out after {}ms", budget.as_millis()));
                return;
            }
            match crate::rt::timeout(remaining, frames.recv()).await {
                Ok(Some(frame)) => yield frame,
                Ok(None) => return,
                Err(()) => {
                    yield DispatchFrame::Error(format!("dispatch timed out after {}ms", budget.as_millis()));
                    return;
                }
            }
        }
    }
}

impl Machines {
    /// A dropped link ends its machine entry and the calls still owed to it.
    pub fn detach(&self, connect_id: &str) {
        let mut state = self.lock();
        state.links.remove(connect_id);
        let owed: Vec<String> = state
            .calls
            .iter()
            .filter(|(_, call)| call.connect_id == connect_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in owed {
            state.calls.remove(&id);
        }
    }
}
