//! The server end of machine tool dispatch (`Machines`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures::stream::{self, BoxStream, Stream, StreamExt};
use serde_json::json;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

use super::{CONNECT_ID_HEADER, Call, DispatchFrame, DispatchStream, Message, Request};
use crate::platform::wire::header_value;
use crate::platform::wire::json_stream;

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
            match crate::platform::rt::timeout(remaining, frames.recv()).await {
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

pub(crate) fn ws_dispatch(
    machines: &Machines,
    headers: &[(String, String)],
    query: &str,
) -> Result<BoxStream<'static, String>, String> {
    let connect_id = header_value(headers, CONNECT_ID_HEADER)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "400:a feed declares its connect id".to_string())?;
    let mut machine = String::new();
    let mut cwd = String::new();
    let mut os = String::new();
    let mut arch = String::new();
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "machine" => machine = v.into_owned(),
            "cwd" => cwd = v.into_owned(),
            "os" => os = v.into_owned(),
            "arch" => arch = v.into_owned(),
            _ => {}
        }
    }
    let (attachment, mut inbox) = machines.attach(connect_id, Some(&machine), &cwd, &os, &arch);
    Ok(json_stream(async_stream::stream! {
        let _attachment = attachment;
        while let Some(message) = inbox.recv().await {
            yield message;
        }
    }))
}

pub(crate) fn exec_line(
    machines: &Machines,
    task_id: &str,
    line: &[u8],
) -> Result<(bool, Vec<u8>), String> {
    match deliver_line(machines, task_id, line) {
        Ok(done) => Ok((
            done,
            serde_json::to_vec(&json!({ "accepted": true })).unwrap(),
        )),
        Err(err) => Err(format!(
            "404:{}",
            json!({ "accepted": false, "error": err.to_string() })
        )),
    }
}

pub(crate) fn exec_eof(
    machines: &Machines,
    task_id: &str,
    buffer: &[u8],
) -> Result<Vec<u8>, String> {
    match deliver_line(machines, task_id, buffer) {
        Ok(true) => Ok(serde_json::to_vec(&json!({ "accepted": true })).unwrap()),
        Ok(false) => {
            match machines.deliver(
                task_id,
                DispatchFrame::Error("the client's stream ended".into()),
            ) {
                Ok(()) => Ok(serde_json::to_vec(&json!({ "accepted": true })).unwrap()),
                Err(err) => Err(format!(
                    "404:{}",
                    json!({ "accepted": false, "error": err.to_string() })
                )),
            }
        }
        Err(err) => Err(format!(
            "404:{}",
            json!({ "accepted": false, "error": err.to_string() })
        )),
    }
}

fn deliver_line(machines: &Machines, task_id: &str, line: &[u8]) -> Result<bool, UnknownTask> {
    let Ok(frame) = serde_json::from_slice::<DispatchFrame>(line) else {
        return Ok(false);
    };
    let terminal = frame.is_terminal();
    machines.deliver(task_id, frame)?;
    Ok(terminal)
}
