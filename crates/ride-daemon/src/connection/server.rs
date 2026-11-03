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
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures::stream::{self, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

use super::{CONNECT_ID_HEADER, Call, Frame, FrameStream, Message, Request};
use crate::http::sse::sse;

/// Why a reply frame was not accepted: no live call has that task id. A task
/// id is drawn at random and sent only down its connection's feed, so knowing
/// it is the right to answer the call.
#[derive(Debug, thiserror::Error)]
#[error("no live call with that task id")]
pub struct UnknownTask;

/// One live connection, as the `connections` list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    pub connect_id: String,
    /// `server` for the daemon's own machine — the client it runs inside
    /// itself, through which its dispatch calls travel like any other — and
    /// `client` for a connected one.
    pub role: &'static str,
    /// The machine the client declared, empty when it declared none: such a
    /// connection stands as its own machine, for nothing else tells two
    /// machines of one make apart, and guessing would run a call on the
    /// wrong one.
    pub machine: String,
    /// The directory the client's relative paths resolve against.
    pub cwd: String,
    /// The client's OS, as `std::env::consts::OS` names it: `macos`,
    /// `windows`, `linux`, `android` or `ios`; empty when undeclared.
    pub os: String,
    /// The client's architecture, as `std::env::consts::ARCH` names it;
    /// empty when undeclared.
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
    /// The machine key of the daemon itself, once it knows it: the one
    /// connection whose calls never leave this process.
    server: Option<String>,
    /// The current link of each connection, by `connect_id`.
    links: HashMap<String, Link>,
    /// The calls not yet ended, by task id.
    calls: HashMap<String, Owed>,
    /// Counts attachments, so the newer feed of a machine wins routing.
    attached: u64,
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
    /// When this link attached, among all links ever: the newest live link
    /// of a machine is the one that serves it.
    when: u64,
    /// When this link last proved itself alive: its attach, then every
    /// heartbeat of its client. A link past [`STALE_AFTER`] without a word
    /// is dead however its socket reads — a client that went away without a
    /// FIN leaves exactly that — and no call is placed on it.
    last_seen: std::time::Instant,
}

/// How long a link goes unheard before it is taken for dead: past a client
/// heartbeat's worth of quiet twice over, and the feed's keep-alive bytes
/// with it, what is left is a socket that carries nothing.
pub const STALE_AFTER: Duration = Duration::from_secs(75);

/// A call its connection has not finished.
struct Owed {
    connect_id: String,
    /// The link it was sent on. The call ends with it, even when its client
    /// has reopened its feed on another.
    link: Uuid,
    caller: UnboundedSender<Frame>,
}

impl Connections {
    /// Notes the machine key of the daemon itself, so `list` can say which
    /// of the connections is the server's own.
    pub(crate) fn declare_server(&self, machine: &str) {
        self.lock().server = Some(machine.to_string());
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
            when: 0,
            last_seen: std::time::Instant::now(),
        };
        let attachment = Attachment {
            connections: self.clone(),
            connect_id: connect_id.to_string(),
            link: link.id,
        };
        let mut state = self.lock();
        state.attached += 1;
        let link = Link {
            when: state.attached,
            ..link
        };
        state.links.insert(connect_id.to_string(), link);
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

    /// The live connection `name` answers to: that connection itself when
    /// one is live by that id, else the newest live connection of the
    /// machine `name` names. A machine is served by its newest link, so a
    /// reopened client takes the routing over, and an older link still up
    /// serves again once the newer one goes away.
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

    /// Every live connection, by `connect_id`.
    pub fn list(&self) -> Vec<Connection> {
        let state = self.lock();
        let mut listed: Vec<Connection> = state
            .links
            .values()
            .map(|link| Connection {
                connect_id: link.connect_id.clone(),
                role: match (&state.server, &link.machine) {
                    (Some(server), Some(machine)) if server == machine => "server",
                    _ => "client",
                },
                machine: link.machine.clone().unwrap_or_default(),
                cwd: link.cwd.clone(),
                os: link.os.clone(),
                arch: link.arch.clone(),
            })
            .collect();
        listed.sort_by(|a, b| a.connect_id.cmp(&b.connect_id));
        listed
    }

    /// A heartbeat of `connect_id`'s client: the link is alive, and its
    /// word is noted. None is a client pinging a feed the server has already
    /// taken down — it will hear of that on the feed itself.
    pub fn ping(&self, connect_id: &str) -> bool {
        let mut state = self.lock();
        if let Some(link) = state.links.get_mut(connect_id) {
            link.last_seen = std::time::Instant::now();
            true
        } else {
            false
        }
    }

    /// Takes every link not heard from past [`STALE_AFTER`] down: the link
    /// is dropped, its feed's inbox closes with it, and the feed — and every
    /// call placed on it — ends. What `now` names is the clock, so a test
    /// can age a link itself.
    pub fn sweep(&self, now: std::time::Instant) {
        let mut state = self.lock();
        state
            .links
            .retain(|_, link| now.duration_since(link.last_seen) < STALE_AFTER);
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
        let now = std::time::Instant::now();
        let Some(link) = find(&state, name)
            .filter(|link| now.duration_since(link.last_seen) < STALE_AFTER)
            .filter(|link| link.inbox.send(request).is_ok())
        else {
            // A link gone quiet past its heartbeats is dead however its
            // socket reads: placing on it would wait the call's whole budget
            // out for an answer that cannot come.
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
fn find<'a>(state: &'a Links, name: &str) -> Option<&'a Link> {
    state.links.get(name).or_else(|| {
        state
            .links
            .values()
            .filter(|link| link.machine.as_deref() == Some(name))
            .max_by_key(|link| link.when)
    })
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
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, &'static str)> {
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
    Ok(sse(async_stream::stream! {
        let _attachment = attachment;
        while let Some(message) = inbox.recv().await {
            yield message;
        }
    }))
}

/// A heartbeat from a connection's client: the feed is alive, its word is
/// noted. A client whose ping lands on nothing hears the feed's end beside
/// it, and reopens.
pub(super) async fn ping(State(connections): State<Connections>, headers: HeaderMap) -> Response {
    let connect_id = headers
        .get(CONNECT_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|id| !id.is_empty());
    match connect_id {
        Some(id) if connections.ping(id) => Json(json!({ "ok": true })).into_response(),
        _ => (StatusCode::NOT_FOUND, "no feed of that connection").into_response(),
    }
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
