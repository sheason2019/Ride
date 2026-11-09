//! The server end: the live connection of each client, and the calls each
//! one owes. One lock covers both, so placing a call, a reply, and a
//! disconnect each see the whole picture; nothing under it awaits. A call
//! lives from the moment it is placed until it ends: at its terminal frame,
//! when its caller lets go or runs out of budget, or when its connection goes
//! away.
//!
//! A connection's downlink is `dispatch`: an SSE feed of what is sent to it.
//! Its uplink is `exec`: the frames of one call, as NDJSON. Both are thin: the
//! connection and the delivery belong to [`Connections`].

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

//// One live connection, as a caller names it: the machine it is, the
/// connection itself, and what it works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    /// The machine's own code.
    pub machine: String,
    /// The connection on it, which is the `random-id` of a call's URL.
    pub connect_id: String,
    pub cwd: String,
    pub os: String,
    pub arch: String,
}

/// A live connection resolved by machine: what routing and every caller
/// needs to know about it. [`Resolved::machine`] is the key to name it by
/// from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub connect_id: String,
    /// The machine key: what the connection's feed declared, or its
    /// `connect_id` when it declared none.
    pub machine: String,
    pub cwd: String,
    pub os: String,
    pub arch: String,
    /// The client's `~/.ride`; `move` resets to it when no path is given.
    pub default_cwd: String,
}

/// The live connections, and the calls each one owes. Clones share them.
#[derive(Clone, Default)]
pub struct Connections {
    state: Arc<Mutex<Links>>,
}

#[derive(Default)]
struct Links {
    /// The machine key of the daemon itself, once it knows it: the anchor
    /// the server's own tools run under.
    server: Option<String>,
    /// The current link of each connection, by `connect_id`.
    links: HashMap<String, Link>,
    /// The calls not yet ended, by task id.
    calls: HashMap<String, Owed>,
}

struct Link {
    /// The connection this link is, kept inside it so a link found by its
    /// machine still knows the connection it routes to.
    connect_id: String,
    id: Uuid,
    cwd: String,
    os: String,
    arch: String,
    /// The machine the client declared; `None` when it declared none, and
    /// the connection is then its own machine.
    machine: Option<String>,
    /// The client's `~/.ride`; `move` resets to it when no path is given.
    default_cwd: String,
    inbox: UnboundedSender<Message>,
}

/// A call its connection has not finished.
struct Owed {
    connect_id: String,
    /// The link it was sent on. The call ends with it, even when its client
    /// has reopened its feed on another.
    link: Uuid,
    caller: UnboundedSender<Frame>,
}

impl Connections {
    /// Notes the connection the daemon itself is served on, so `machines`
    /// can say which of them is the server's own.
    pub(crate) fn declare_server(&self, machine: &str) {
        self.lock().server = Some(machine.to_string());
    }

    /// The connection the daemon itself is served on, if it has one.
    pub fn server_machine(&self) -> Option<String> {
        self.lock().server.clone()
    }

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
        default_cwd: &str,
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
            default_cwd: default_cwd.to_string(),
            inbox,
        };
        let attachment = Attachment {
            connections: self.clone(),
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

    /// The live connection `connect_id` names, when it is live.
    pub fn resolve(&self, name: &str) -> Option<Resolved> {
        let state = self.lock();
        let link = find(&state, name)?;
        Some(Resolved {
            machine: link
                .machine
                .clone()
                .unwrap_or_else(|| link.connect_id.clone()),
            connect_id: link.connect_id.clone(),
            cwd: link.cwd.clone(),
            os: link.os.clone(),
            arch: link.arch.clone(),
            default_cwd: link.default_cwd.clone(),
        })
    }

    /// Every live connection, as the URL a call is written with, and what
    /// that connection works on.
    pub fn list(&self) -> Vec<Live> {
        let state = self.lock();
        let mut listed: Vec<Live> = state
            .links
            .values()
            .map(|link| Live {
                // A connection that declared no machine is its own.
                machine: link
                    .machine
                    .clone()
                    .unwrap_or_else(|| link.connect_id.clone()),
                connect_id: link.connect_id.clone(),
                cwd: link.cwd.clone(),
                os: link.os.clone(),
                arch: link.arch.clone(),
            })
            .collect();
        listed.sort_by(|one, other| one.connect_id.cmp(&other.connect_id));
        listed
    }

    /// Places a call on the connection `name` resolves to, and streams its
    /// frames. The client holds the call to `timeout`, and so does the
    /// caller: a call with no answer by then is cancelled. A machine no
    /// live connection serves answers with a failure, for a name is all the
    /// caller ever held.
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
            connections: self.clone(),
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

/// The link `name` answers to, among `state`'s live links: the connection
/// itself when one is live by that id — an older store's entry or a call
/// that names a connection outright still reaches it — else the newest link
/// of the machine `name` names. Links are few; a scan under the lock beats
/// an index that a drop must mend.
/// The live connection `connect_id` names, when one is live.
///
/// A call names the connection it runs on, so nothing here falls back to
/// another connection of the same machine: two clients of one machine are
/// two places a call may go, and only the one named is it.
fn find<'a>(state: &'a Links, connect_id: &str) -> Option<&'a Link> {
    state.links.get(connect_id)
}

/// A connection's feed, held for as long as it is open. Dropping it takes the
/// feed down.
pub struct Attachment {
    connections: Connections,
    connect_id: String,
    link: Uuid,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let mut state = self.connections.lock();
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
    connections: Connections,
    task_id: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.connections.lock();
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
    /// The stable identity of the machine the client runs on, minted once
    /// under its `~/.ride`; empty when an older client says nothing, and
    /// the connection then stands as its own machine.
    #[serde(default)]
    machine: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    arch: String,
    #[serde(default)]
    default_cwd: String,
}

/// A connection's downlink, as its client declares it. The attachment rides
/// inside the stream, so the feed is up exactly as long as the response is:
/// when the client goes away, the stream is dropped, and the attachment with
/// it.
pub(super) async fn dispatch(
    State(connections): State<Connections>,
    headers: HeaderMap,
    Query(feed): Query<Feed>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, (StatusCode, &'static str)> {
    let connect_id = headers
        .get(CONNECT_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|id| !id.is_empty())
        .ok_or((StatusCode::BAD_REQUEST, "a feed declares its connect id"))?;
    let (attachment, mut inbox) = connections.attach(
        connect_id,
        Some(&feed.machine),
        &feed.cwd,
        &feed.os,
        &feed.arch,
        &feed.default_cwd,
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
    State(connections): State<Connections>,
    Path(task_id): Path<String>,
    body: Body,
) -> Response {
    let mut bytes = body.into_data_stream();
    let mut buffer = Vec::new();

    while let Some(Ok(chunk)) = bytes.next().await {
        buffer.extend_from_slice(&chunk);
        while let Some(newline) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=newline).collect();
            match deliver_line(&connections, &task_id, &line) {
                Ok(false) => {}
                Ok(true) => return accepted(),
                Err(e) => return refused(e),
            }
        }
    }

    // The body ended before a terminal frame: the call ends here, as a failure.
    match deliver_line(&connections, &task_id, &buffer) {
        Ok(true) => accepted(),
        Ok(false) => {
            match connections.deliver(&task_id, Frame::Error("the client's stream ended".into())) {
                Ok(()) => accepted(),
                Err(e) => refused(e),
            }
        }
        Err(e) => refused(e),
    }
}

/// Deliver one NDJSON line. Blank and unreadable lines are skipped. Returns
/// whether the frame was terminal.
fn deliver_line(
    connections: &Connections,
    task_id: &str,
    line: &[u8],
) -> Result<bool, UnknownTask> {
    let Ok(frame) = serde_json::from_slice::<Frame>(line) else {
        return Ok(false);
    };
    let terminal = frame.is_terminal();
    connections.deliver(task_id, frame)?;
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
