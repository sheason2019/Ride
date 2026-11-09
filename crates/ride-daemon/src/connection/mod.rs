//! The connections clients offer the server, and the tool calls they carry:
//! one agent's dispatch tools run wherever a call says. A client process is
//! one connection, named by the `connect_id` it draws once and declares on
//! every request it signs. Its feed also declares the machine it runs on —
//! a stable identity, outliving the process — beside the directory it works
//! in and the OS and architecture its tools run on, so an agent can judge
//! what a machine can do before it calls. A call that names a machine or a
//! `connect_id` is placed on that machine's live connection — the newest
//! feed it has, so a restarted client takes its calls over; the server
//! sends it down the connection's feed and relays the frames the client
//! posts back. A call that names none runs on the server itself, in
//! process.
//!
//! What travels is a tool's name, its input as the model wrote it, and the
//! events the tool streams back. The client runs the tool itself.
//!
//! [`server`] is the server end: [`Connections`] places each call and routes
//! its frames, a connection's downlink is `dispatch`, an SSE feed of what is
//! sent to it, and its uplink is `exec`, the frames of one call. The client
//! end is the process's [`crate::DaemonClient`]: it holds the downlink open,
//! [`serve`]s it, and posts the frames back. [`Dispatched`] is the tool the
//! agent holds for a call; one that names no connection is [`run`] here.

mod dispatched;
mod server;

#[cfg(test)]
mod tests;

pub(crate) use dispatched::Dispatched;
pub(crate) use server::Attachment;
pub use server::Connections;

use crate::credential::{AuthState, auth_middleware};
use crate::tools::dispatch_tools;
use axum::Router;
use axum::routing::{get, post};
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use ride_ai::ContentBlock;
use ride_runtime::tools::{Caller, ToolEvent, ToolOutputDelta};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::task::{AbortHandle, JoinSet};

/// The header a client declares its `connect_id` in.
pub(crate) const CONNECT_ID_HEADER: &str = "x-ride-connect-id";

/// How much of a drawn id a `connect_id` keeps.
///
/// Eight hexadecimal characters tell the connections of one workspace apart
/// — a handful of clients, at most — and fit in a URL a model writes by hand
/// without the rest of the place being lost in it. What it must not do is
/// repeat within a workspace, which eight characters of a drawn UUID do not.
const CONNECT_ID_CHARS: usize = 8;

static CONNECT_ID: LazyLock<String> = LazyLock::new(draw_connect_id);

/// This process's `connect_id`.
pub(crate) fn connect_id() -> &'static str {
    &CONNECT_ID
}

/// A fresh `connect_id`: the head of a drawn UUID, short enough to read.
fn draw_connect_id() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(CONNECT_ID_CHARS)
        .collect()
}

/// A tool call: which tool, its input, and who it runs for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub caller: Caller,
    pub tool: String,
    pub input: Value,
}

/// A call as it travels to its connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub task_id: String,
    pub call: Call,
    pub timeout_ms: u64,
}

/// What a connection's feed carries to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    Dispatch(Request),
    Cancel { task_id: String },
}

/// One frame of a call: increments of its output as they happen, then exactly
/// one terminal frame, the tool's answer or its failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Frame {
    OutputDelta(ToolOutputDelta),
    Done(Vec<ContentBlock>),
    Error(String),
}

impl Frame {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Frame::OutputDelta(_))
    }
}

impl From<ToolEvent> for Frame {
    fn from(event: ToolEvent) -> Self {
        match event {
            ToolEvent::OutputDelta(delta) => Frame::OutputDelta(delta),
            ToolEvent::Done(Ok(blocks)) => Frame::Done(blocks),
            ToolEvent::Done(Err(err)) => Frame::Error(err.to_string()),
        }
    }
}

impl From<Frame> for ToolEvent {
    fn from(frame: Frame) -> Self {
        match frame {
            Frame::OutputDelta(delta) => ToolEvent::OutputDelta(delta),
            Frame::Done(blocks) => ToolEvent::Done(Ok(blocks)),
            Frame::Error(message) => ToolEvent::Done(Err(message.into())),
        }
    }
}

/// The frames of one call, in order. The stream ends after its terminal frame.
/// Dropping it cancels the call.
pub type FrameStream = BoxStream<'static, Frame>;

/// The server end's routes, under the auth middleware: the machine a
/// connection runs on is the one its access token speaks for.
pub fn router(connections: Connections, auth: AuthState) -> Router {
    Router::new()
        .route("/api/dispatch", get(server::dispatch))
        .route("/api/exec/{task_id}", post(server::exec))
        .route_layer(axum::middleware::from_fn_with_state(auth, auth_middleware))
        .with_state(connections)
}

/// Serves one feed until its messages end. It knows no transport: `carry`
/// takes one call's frames back to the server, and a cancelled call is
/// aborted wherever it is, carrying included. Every call still running is
/// aborted before this returns.
pub(crate) async fn serve<C, F>(mut messages: impl Stream<Item = Message> + Unpin, carry: C)
where
    C: Fn(String, FrameStream) -> F,
    F: Future<Output = ()> + Send + 'static,
{
    let mut calls = JoinSet::new();
    let mut running: HashMap<String, AbortHandle> = HashMap::new();
    loop {
        tokio::select! {
            message = messages.next() => match message {
                Some(Message::Dispatch(request)) => {
                    let budget = Duration::from_millis(request.timeout_ms.max(1));
                    let frames = run(request.call, budget);
                    let handle = calls.spawn(carry(request.task_id.clone(), frames));
                    running.insert(request.task_id, handle);
                }
                Some(Message::Cancel { task_id }) => {
                    if let Some(handle) = running.remove(&task_id) {
                        handle.abort();
                    }
                }
                None => return,
            },
            Some(done) = calls.join_next_with_id(), if !calls.is_empty() => {
                let id = done.map_or_else(|err| err.id(), |(id, ())| id);
                running.retain(|_, handle| handle.id() != id);
            }
        }
    }
}

/// Runs the tool `call` names, here: its output, then its answer. A tool
/// still running at `budget` is dropped, which ends whatever it started.
pub(crate) fn run(call: Call, budget: Duration) -> FrameStream {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        let unsupported = Frame::Error(format!(
            "tool `{}` is not supported on {}",
            call.tool,
            std::env::consts::OS,
        ));
        return futures::stream::iter([unsupported]).boxed();
    }
    let deadline = tokio::time::Instant::now() + budget;
    async_stream::stream! {
        let tools = dispatch_tools(&call.caller);
        let Some(tool) = tools.iter().find(|tool| tool.spec().name == call.tool) else {
            yield Frame::Error(format!("this machine has no tool `{}`", call.tool));
            return;
        };
        let mut events = tool.call(call.input);
        loop {
            let frame = match tokio::time::timeout_at(deadline, events.next()).await {
                Ok(Some(event)) => Frame::from(event),
                Ok(None) => Frame::Error("the tool ended without an answer".into()),
                Err(_) => Frame::Error("timed out".into()),
            };
            let terminal = frame.is_terminal();
            yield frame;
            if terminal {
                return;
            }
        }
    }
    .boxed()
}

/// A connection attached and served in this process, for tests: `serve`
/// runs the calls placed on the connection, and every frame goes back the
/// way a client's posts would. Dropping the returned attachment closes the
/// feed. One helper, so each test says only what its connection declares.
#[cfg(test)]
pub(crate) fn serve_feed(
    connections: &Connections,
    connect_id: &str,
    machine: Option<&str>,
    cwd: &str,
) -> Attachment {
    let (attachment, inbox) = connections.attach(
        connect_id,
        machine,
        cwd,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let messages = futures::stream::unfold(inbox, |mut inbox| async move {
        inbox.recv().await.map(|message| (message, inbox))
    });
    let connections = connections.clone();
    tokio::spawn(serve(Box::pin(messages), move |task_id, mut frames| {
        let connections = connections.clone();
        async move {
            while let Some(frame) = frames.next().await {
                if connections.deliver(&task_id, frame).is_err() {
                    break;
                }
            }
        }
    }));
    attachment
}

/// The daemon's own client: the daemon serves itself the way it serves any
/// machine, by holding a feed of its own and answering the calls placed on
/// it here, in this process. That keeps one rule for every call that names a
/// place — an anchor names a machine, and a call goes down that machine's
/// live feed — with the server standing as a machine like the rest, and no
/// branch in dispatch for "the daemon itself".
///
/// Dropping the returned guard takes the feed down.
pub(crate) struct OwnClient(#[allow(dead_code)] Attachment);

/// Serves this daemon to itself, on `connect_id`, as the machine `machine`
/// whose `~/.ride` is `default_cwd`, working in `cwd`.
pub(crate) fn serve_own_client(
    connections: &Connections,
    connect_id: &str,
    machine: &str,
    cwd: &str,
) -> OwnClient {
    let (feed, inbox) = connections.attach(
        connect_id,
        Some(machine),
        cwd,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let messages = futures::stream::unfold(inbox, |mut inbox| async move {
        inbox.recv().await.map(|message| (message, inbox))
    });
    let serving = connections.clone();
    tokio::spawn(serve(Box::pin(messages), move |task_id, mut frames| {
        let serving = serving.clone();
        async move {
            while let Some(frame) = frames.next().await {
                if serving.deliver(&task_id, frame).is_err() {
                    break;
                }
            }
        }
    }));
    OwnClient(feed)
}
