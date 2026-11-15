//! The machines this daemon may dispatch to, and the tool calls they carry.

mod dispatched;
pub(crate) mod server;

#[cfg(test)]
mod tests;

pub(crate) use dispatched::Dispatched;
#[cfg(test)]
pub(crate) use dispatched::parse_machine_url;
pub(crate) use server::Attachment;
pub use server::{Machine, Machines};

use crate::ai::ContentBlock;
use crate::machine::tools::dispatch_tools;
use crate::platform::rt::{AbortGuard, spawn, spawn_abortable, timeout};
use crate::workspace::tools::{Caller, ToolEvent, ToolOutputDelta};
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

pub(crate) const CONNECT_ID_HEADER: &str = "x-ride-connect-id";
const CONNECT_ID_CHARS: usize = 8;
const MACHINE_CODE_CHARS: usize = 6;

static CONNECT_ID: RwLock<Option<String>> = RwLock::new(None);

pub(crate) fn set_connect_id(id: String) {
    if !id.is_empty() {
        *CONNECT_ID.write().unwrap_or_else(|e| e.into_inner()) = Some(id);
    }
}

pub(crate) fn connect_id() -> String {
    CONNECT_ID
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(draw_connect_id)
}

pub(crate) fn draw_connect_id() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(CONNECT_ID_CHARS)
        .collect()
}

static DECLARED: OnceLock<String> = OnceLock::new();
static HOST_PLATFORM: RwLock<Option<(String, String)>> = RwLock::new(None);
static HOST_CWD: RwLock<Option<String>> = RwLock::new(None);
static MACHINE_CODE: RwLock<Option<String>> = RwLock::new(None);

pub(crate) fn set_host_identity(code: String, os: String, arch: String) {
    if !code.is_empty() {
        *MACHINE_CODE.write().unwrap_or_else(|e| e.into_inner()) = Some(code);
    }
    *HOST_PLATFORM.write().unwrap_or_else(|e| e.into_inner()) = Some((os, arch));
}

pub(crate) fn set_host_env(code: String, cwd: String, os: String, arch: String, connect: String) {
    set_host_identity(code, os, arch);
    set_connect_id(connect);
    if !cwd.is_empty() {
        *HOST_CWD.write().unwrap_or_else(|e| e.into_inner()) = Some(cwd);
    }
}

pub(crate) fn host_cwd() -> String {
    if let Some(cwd) = HOST_CWD.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return cwd;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::current_dir()
            .ok()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    }
    #[cfg(target_arch = "wasm32")]
    {
        String::new()
    }
}

pub(crate) fn host_os_arch() -> (String, String) {
    if let Some(pair) = HOST_PLATFORM
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return pair;
    }
    (std::env::consts::OS.into(), std::env::consts::ARCH.into())
}

pub(crate) fn machine_code() -> String {
    if let Some(code) = MACHINE_CODE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return code;
    }
    let resolved = DECLARED.get().map(|d| shorten(d)).unwrap_or_default();
    *MACHINE_CODE.write().unwrap_or_else(|e| e.into_inner()) = Some(resolved.clone());
    resolved
}

pub fn declare_machine(identifier: impl Into<String>) {
    let identifier = identifier.into().trim().to_string();
    if !identifier.is_empty() {
        let code = shorten(&identifier);
        let _ = DECLARED.set(identifier);
        *MACHINE_CODE.write().unwrap_or_else(|e| e.into_inner()) = Some(code);
    }
}

fn shorten(identifier: &str) -> String {
    if identifier.is_empty() {
        return String::new();
    }
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for byte in identifier.as_bytes() {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    format!("{hash:032x}")
        .chars()
        .take(MACHINE_CODE_CHARS)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub caller: Caller,
    pub tool: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub task_id: String,
    pub call: Call,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    Dispatch(Request),
    Cancel { task_id: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

pub type DispatchStream = BoxStream<'static, DispatchFrame>;

pub(crate) async fn serve<C, F>(mut messages: impl Stream<Item = Message> + Unpin, carry: C)
where
    C: Fn(String, DispatchStream) -> F,
    F: Future<Output = ()> + Send + 'static,
{
    let mut running: HashMap<String, AbortGuard> = HashMap::new();
    while let Some(message) = messages.next().await {
        match message {
            Message::Dispatch(request) => {
                let budget = Duration::from_millis(request.timeout_ms.max(1));
                let frames = run(request.call, budget);
                let task_id = request.task_id.clone();
                let guard = spawn_abortable(carry(task_id.clone(), frames));
                running.insert(task_id, guard);
            }
            Message::Cancel { task_id } => {
                if let Some(handle) = running.remove(&task_id) {
                    handle.abort();
                }
            }
        }
    }
    for (_, handle) in running {
        handle.abort();
    }
}

pub(crate) fn run(call: Call, budget: Duration) -> DispatchStream {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        let unsupported = DispatchFrame::Error(format!(
            "tool `{}` is not supported on {}",
            call.tool,
            std::env::consts::OS,
        ));
        return futures::stream::iter([unsupported]).boxed();
    }
    let started = Instant::now();
    async_stream::stream! {
        let tools = dispatch_tools(&call.caller);
        let Some(tool) = tools.iter().find(|tool| tool.spec().name == call.tool) else {
            yield DispatchFrame::Error(format!("this machine has no tool `{}`", call.tool));
            return;
        };
        let mut events = tool.call(call.input);
        loop {
            let remaining = budget.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                yield DispatchFrame::Error("timed out".into());
                return;
            }
            let frame = match timeout(remaining, events.next()).await {
                Ok(Some(event)) => DispatchFrame::from(event),
                Ok(None) => DispatchFrame::Error("the tool ended without an answer".into()),
                Err(()) => DispatchFrame::Error("timed out".into()),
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

#[cfg(test)]
pub(crate) fn serve_feed(
    machines: &Machines,
    connect_id: &str,
    machine: Option<&str>,
    cwd: &str,
) -> Attachment {
    let (os, arch) = host_os_arch();
    let (attachment, inbox) = machines.attach(connect_id, machine, cwd, &os, &arch);
    let messages = futures::stream::unfold(inbox, |mut inbox| async move {
        inbox.recv().await.map(|message| (message, inbox))
    });
    let machines = machines.clone();
    spawn(serve(Box::pin(messages), move |task_id, mut frames| {
        let machines = machines.clone();
        async move {
            while let Some(frame) = frames.next().await {
                if machines.deliver(&task_id, frame).is_err() {
                    break;
                }
            }
        }
    }));
    attachment
}

pub(crate) fn serve_own_client(
    machines: &Machines,
    connect_id: &str,
    machine: &str,
    cwd: &str,
) -> Attachment {
    let (os, arch) = host_os_arch();
    let (feed, inbox) = machines.attach(connect_id, Some(machine), cwd, &os, &arch);
    let messages = futures::stream::unfold(inbox, |mut inbox| async move {
        inbox.recv().await.map(|message| (message, inbox))
    });
    let serving = machines.clone();
    spawn(serve(Box::pin(messages), move |task_id, mut frames| {
        let serving = serving.clone();
        async move {
            while let Some(frame) = frames.next().await {
                if serving.deliver(&task_id, frame).is_err() {
                    break;
                }
            }
        }
    }));
    feed
}
