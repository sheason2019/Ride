//! The server end: the live connection of each client, and the calls each
//! one owes. One lock covers both, so placing a call, a reply, and a
//! disconnect each see the whole picture; nothing under it awaits. A call
//! lives from the moment it is placed until it ends: at its terminal frame,
//! when its caller lets go or runs out of budget, or when its connection goes
//! away.
//!
//! A connection's downlink is `dispatch`: an SSE feed of what is sent to it.
//! Its uplink is `exec`: the frames of one call, as NDJSON. Both are thin: the
//! connection and the delivery belong to [`Machines`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

use super::{CONNECT_ID_HEADER, Call, Frame, FrameStream, Message, Request};
use crate::http::sse::ws;

/// Why a reply frame was not accepted: no live call has that task id. A task
/// id is drawn at random and sent only down its connection's feed, so knowing
/// it is the right to answer the call.
#[derive(Debug, thiserror::Error)]
#[error("no live call with that task id")]
pub struct UnknownTask;

/// One live machine, as a caller names it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Machine {
    /// The URL a call writes to reach it:
    /// `<machine-code>@<connect-id>:<cwd>`.
    pub machine: String,
    pub os: String,
    pub arch: String,
}

/// The machines a call may run on: one entry per live client, and the calls
/// each one owes. Clones share them.
///
/// A machine is only ever what a live feed says it is, so nothing here is
/// written down: the entry goes when the feed goes, and a call naming it
/// fails from then on.
#[derive(Clone, Default)]
pub struct Machines {
    state: Arc<Mutex<Links>>,
}

#[derive(Default)]
struct Links {
    /// The live machine of each `connect_id`.
    links: HashMap<String, Link>,
    /// The calls not yet ended, by task id.
    calls: HashMap<String, Owed>,
}

struct Link {
    /// The id this machine answers to, the `random-id` of a call's URL.
    connect_id: String,
    id: Uuid,
    cwd: String,
    os: String,
    arch: String,
    /// The machine code the client declared; `None` when it declared none,
    /// and the client then stands as its own machine.
    machine: Option<String>,
    inbox: UnboundedSender<Message>,
}

impl Link {
    /// The machine and connection a call names: `<machine-code>@<id>`. A
    /// client that declared no code is its own machine, named by its id.
    fn url(&self) -> String {
        let code = self.machine.as_deref().unwrap_or(&self.connect_id);
        format!("{code}@{}", self.connect_id)
    }
}

/// A call its machine has not finished.
struct Owed {
    connect_id: String,
    /// The link it was sent on. The call ends with it, even when its client
    /// has reopened its feed on another.
    link: Uuid,
    caller: UnboundedSender<Frame>,
}

impl Machines {
    /// The feed of `connect_id` comes up, serving `machine` (declared by
    /// the client, `None` when it said nothing), working in `cwd` on
    /// `os`/`arch`, and replaces any older feed of the same connection for
    /// routing. The returned inbox carries what is sent to it. Dropping the
    /// [`Attachment`] takes the feed down: the inbox closes, and every call
    /// placed on it fails as disconnected.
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

    /// A frame for the call `task_id`. A terminal frame ends the call.
    pub fn deliver(&self, task_id: &str, frame: Frame) -> Result<(), UnknownTask> {
        let mut state = self.lock();
        let owed = state.calls.get(task_id).ok_or(UnknownTask)?;
        let terminal = frame.is_terminal();
        let _ = owed.caller.send(frame);
        if terminal {
            state.calls.remove(task_id);
        }
        Ok(())
    }

    /// Every live machine, as the URL a call reaches it with, in the order
    /// the URLs read.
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

    /// Places a call on the machine `name` names, and streams its frames.
    /// The client holds the call to `timeout`, and so does the caller: a
    /// call with no answer by then is cancelled. A machine no live feed
    /// serves answers with a failure, for a name is all the caller held.
    pub fn dispatch(&self, name: &str, call: Call, timeout: Duration) -> FrameStream {
        let task_id = Uuid::new_v4().to_string();
        let request = Message::Dispatch(Request {
            task_id: task_id.clone(),
            call,
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        });
        let mut state = self.lock();
        let Some(link) = find(&state, name).filter(|link| link.inbox.send(request).is_ok()) else {
            let offline = Frame::Error(format!("machine `{name}` is not online"));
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

    /// The lock. Every mutation is a few plain inserts and removes, so a
    /// poisoned lock still guards consistent data, and a `Drop` must never
    /// panic.
    fn lock(&self) -> MutexGuard<'_, Links> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The machine `connect_id` names, when it is live.
///
/// A call names the machine it runs on outright, so nothing here falls back
/// to another machine with the same code: two clients of one machine are two
/// places a call may go, and only the one named is it.
fn find<'a>(state: &'a Links, connect_id: &str) -> Option<&'a Link> {
    state.links.get(connect_id)
}

/// A connection's feed, held for as long as it is open. Dropping it takes the
/// feed down.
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
                let _ = owed.caller.send(Frame::Error("connection closed".into()));
            }
            !lost
        });
    }
}

/// A caller's hold on its call. Dropping it cancels the call, unless the call
/// has already ended: its client is told so, on the feed it was sent on.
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

/// The frames of one call, up to its end or its budget. A call ends once its
/// terminal frame is delivered or its feed goes away, which drops its sender.
/// The stream holds the lease, so a call is cancelled however its caller lets
/// go.
fn relay(
    lease: Lease,
    mut frames: UnboundedReceiver<Frame>,
    timeout: Duration,
) -> impl Stream<Item = Frame> + Send {
    async_stream::stream! {
        let _lease = lease;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, frames.recv()).await {
                Ok(Some(frame)) => yield frame,
                Ok(None) => return,
                Err(_) => {
                    yield Frame::Error(format!("dispatch timed out after {}ms", timeout.as_millis()));
                    return;
                }
            }
        }
    }
}

/// What a feed declares beside its `connect_id`.
#[derive(Deserialize)]
pub(super) struct Feed {
    /// The machine the client runs on, by the code its system gives; empty
    /// when its system keeps none, and the connection then stands as its
    /// own.
    #[serde(default)]
    machine: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    arch: String,
}

/// A connection's downlink, as its client declares it. The attachment rides
/// inside the stream, so the feed is up exactly as long as the response is:
/// when the client goes away, the stream is dropped, and the attachment with
/// it.
pub(super) async fn dispatch(
    State(machines): State<Machines>,
    headers: HeaderMap,
    Query(feed): Query<Feed>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, (StatusCode, &'static str)> {
    let connect_id = headers
        .get(CONNECT_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|id| !id.is_empty())
        .ok_or((StatusCode::BAD_REQUEST, "a feed declares its connect id"))?;
    let (attachment, mut inbox) = machines.attach(
        connect_id,
        Some(&feed.machine),
        &feed.cwd,
        &feed.os,
        &feed.arch,
    );
    Ok(ws(
        upgrade,
        async_stream::stream! {
            let _attachment = attachment;
            while let Some(message) = inbox.recv().await {
                yield message;
            }
        },
    ))
}

/// A connection's uplink for one call: NDJSON, one [`Frame`] per line. The
/// frames go to the call they were placed on. A frame for a call that has
/// already ended is refused.
pub(super) async fn exec(
    State(machines): State<Machines>,
    Path(task_id): Path<String>,
    body: Body,
) -> Response {
    let mut bytes = body.into_data_stream();
    let mut buffer = Vec::new();

    while let Some(Ok(chunk)) = bytes.next().await {
        buffer.extend_from_slice(&chunk);
        while let Some(newline) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=newline).collect();
            match deliver_line(&machines, &task_id, &line) {
                Ok(false) => {}
                Ok(true) => return accepted(),
                Err(e) => return refused(e),
            }
        }
    }

    // The body ended before a terminal frame: the call ends here, as a failure.
    match deliver_line(&machines, &task_id, &buffer) {
        Ok(true) => accepted(),
        Ok(false) => {
            match machines.deliver(&task_id, Frame::Error("the client's stream ended".into())) {
                Ok(()) => accepted(),
                Err(e) => refused(e),
            }
        }
        Err(e) => refused(e),
    }
}

/// Deliver one NDJSON line. Blank and unreadable lines are skipped. Returns
/// whether the frame was terminal.
fn deliver_line(machines: &Machines, task_id: &str, line: &[u8]) -> Result<bool, UnknownTask> {
    let Ok(frame) = serde_json::from_slice::<Frame>(line) else {
        return Ok(false);
    };
    let terminal = frame.is_terminal();
    machines.deliver(task_id, frame)?;
    Ok(terminal)
}

fn accepted() -> Response {
    Json(json!({ "accepted": true })).into_response()
}

fn refused(e: UnknownTask) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "accepted": false, "error": e.to_string() })),
    )
        .into_response()
}
