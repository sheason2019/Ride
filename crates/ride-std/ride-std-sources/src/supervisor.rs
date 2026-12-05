//! The stdio supervisor, moved whole from `workspace/sources/{mod,stdio}.rs`.
//! It runs each configured source as a host process, handshakes JSON-RPC on
//! its stdin, delivers `inbox/submit` into subscribed agents over
//! `ride-std::agent::api`, and writes their settled answers back.
//! Timers come from this component's WASI clock and tasks from its own task set.

use crate::config::SourceConfig;
use crate::ride::kernel::process::{self, ProcessEvent, SpawnRequest};
use crate::ride::std_agent::api::PostRequest;
use crate::ride::std_agent::events::{AgentEvent, Status};
use crate::ride::std_provider::types::ContentBlock;
use futures::{FutureExt, StreamExt, future::BoxFuture, stream::BoxStream};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use wit_bindgen::rt::async_support::{JoinHandle, spawn_local};

type Extra = BTreeMap<String, Value>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const STABLE: Duration = Duration::from_secs(60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const DEDUP: usize = 2048;
const REPLY_BUFFER: usize = 64;
const MAX_LINE: usize = 16 * 1024 * 1024;

/// Wait on this component's monotonic clock, without yielding for a zero wait.
async fn sleep(dur: Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

/// `fut`, or `None` when `dur` passes first.
async fn wait_within<F: Future>(dur: Duration, fut: F) -> Option<F::Output> {
    let fut = std::pin::pin!(fut);
    let timer = std::pin::pin!(sleep(dur));
    match futures::future::select(fut, timer).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

/// Source name -> the stdin writer for its process. The reply callback uses it
/// to write `inbox/reply` back once a delivered turn settles.
static REPLIES: LazyLock<Mutex<HashMap<String, mpsc::Sender<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// One source's config fingerprint and the task supervising it.
type Supervised = (String, JoinHandle<()>);

/// Source name -> its supervisor task and the config fingerprint it runs.
static RUNNING: LazyLock<Mutex<HashMap<String, Supervised>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// item id -> exactly which source and sender this reply belongs to. Without
/// it, two sources subscribing the same agent would cross their replies.
struct PendingReply {
    agent_id: String,
    source: String,
    conversation: String,
    from: String,
    taken: bool,
}

static PENDING: LazyLock<Mutex<HashMap<String, PendingReply>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE_ITEMS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static FINISHED: LazyLock<Mutex<VecDeque<(String, Status)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));
static BOOT: LazyLock<Mutex<Option<JoinHandle<()>>>> = LazyLock::new(|| Mutex::new(None));

const PENDING_MAX: usize = 8192;
const FINISHED_CAP: usize = 128;

pub(crate) fn reconcile(sources: BTreeMap<String, SourceConfig>) {
    let desired: HashMap<String, String> = sources
        .iter()
        .filter(|(_, source)| source.enabled)
        .map(|(name, source)| (name.clone(), fingerprint(name, source)))
        .collect();
    let stale: Vec<String> = {
        let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        running
            .iter()
            .filter(|(id, (fp, _))| desired.get(*id).is_none_or(|want| want != fp))
            .map(|(id, _)| id.clone())
            .collect()
    };
    for id in stale {
        if let Some((_, mut guard)) = RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            guard.cancel();
        }
        REPLIES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }
    for (name, fp) in desired {
        if RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&name)
        {
            continue;
        }
        let Some(source) = sources.get(&name).cloned() else {
            continue;
        };
        let guard = spawn_local(supervise(name.clone(), source));
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name, (fp, guard));
    }
}

pub(crate) fn defer_reconcile() {
    let handle = spawn_local(async move {
        for _ in 0..20 {
            sleep(Duration::from_millis(50)).await;
            match crate::config::try_load().await {
                Ok(Some(sources)) => {
                    reconcile(sources);
                    break;
                }
                Ok(None) => continue,
                Err(err) => {
                    eprintln!("sources: deferred config load failed: {err}");
                    break;
                }
            }
        }
    });
    if let Some(mut previous) = BOOT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(handle)
    {
        previous.cancel();
    }
}

pub(crate) fn stop_all() {
    if let Some(mut handle) = BOOT.lock().unwrap_or_else(|e| e.into_inner()).take() {
        handle.cancel();
    }
    for (_, (_, mut guard)) in RUNNING.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        guard.cancel();
    }
    REPLIES.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn fingerprint(name: &str, config: &SourceConfig) -> String {
    serde_json::to_string(&(name, config)).unwrap_or_default()
}

async fn supervise(name: String, source: SourceConfig) {
    let mut backoff = Backoff::default();
    loop {
        let began = Instant::now();
        let started = wait_within(CONNECT_TIMEOUT, start(&name, &source)).await;
        match started {
            Some(Ok(closed)) => {
                closed.await;
                if began.elapsed() >= STABLE {
                    backoff.reset();
                } else {
                    backoff.bump();
                }
            }
            Some(Err(err)) => {
                eprintln!("source `{name}`: {err}");
                backoff.bump();
            }
            None => {
                eprintln!(
                    "source `{name}`: no answer within {}s",
                    CONNECT_TIMEOUT.as_secs()
                );
                backoff.bump();
            }
        }
        sleep(backoff.next()).await;
    }
}

async fn start(name: &str, source: &SourceConfig) -> Result<BoxFuture<'static, ()>, String> {
    let (mut writer, reader) = crate::wit_stream::new::<String>();
    let (replies, mut inbox) = mpsc::channel::<String>(REPLY_BUFFER);
    REPLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_string(), replies.clone());
    spawn_local(async move {
        while let Some(line) = inbox.recv().await {
            if writer.write_one(line).await.is_some() {
                break;
            }
        }
    });
    let mut process_reader = process::spawn(
        SpawnRequest {
            command: source.command.clone(),
            args: source.args.clone(),
            env: source.env.clone().into_iter().collect(),
            cwd: None,
        },
        Some(reader),
    )
    .await
    .map_err(|err| match err {
        process::SpawnError::Forbidden(message) | process::SpawnError::Failed(message) => message,
    })?;
    let raw_events: BoxStream<'static, ProcessEvent> = Box::pin(async_stream::stream! {
        while let Some(event) = process_reader.next().await {
            yield event;
        }
    });
    let mut events = line_framed(raw_events);
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocol": 1, "name": name }
    });
    replies
        .send(init.to_string())
        .await
        .map_err(|_| format!("source `{name}`: stdin closed before initialize"))?;
    let first = wait_within(Duration::from_secs(10), async {
        loop {
            match events.next().await? {
                ProcessEvent::Stdout(line) => return Some(line),
                ProcessEvent::Stderr(line) => eprintln!("source `{name}`: {line}"),
                _ => return None,
            }
        }
    })
    .await
    .ok_or_else(|| format!("source `{name}` did not answer initialize"))?
    .ok_or_else(|| format!("source `{name}` closed during initialize"))?;
    let reply: Value = serde_json::from_str(&first).map_err(|err| err.to_string())?;
    if reply.get("error").is_some() || reply.get("result").is_none() {
        return Err(format!("source `{name}` refused initialize"));
    }
    let subscribers = source.subscribers.clone();
    let tips = source.tips.clone();
    let name = name.to_string();
    Ok(async move {
        let mut dedup: VecDeque<String> = VecDeque::new();
        while let Some(event) = events.next().await {
            let text = match event {
                ProcessEvent::Stdout(text) => text,
                ProcessEvent::Stderr(line) => {
                    eprintln!("source `{name}`: {line}");
                    continue;
                }
                _ => {
                    eprintln!("source `{name}`: process closed");
                    break;
                }
            };
            let Ok(message): Result<Value, _> = serde_json::from_str(&text) else {
                eprintln!("source `{name}`: unreadable line: {text}");
                continue;
            };
            if message.get("method").and_then(Value::as_str) == Some("inbox/submit") {
                deliver(
                    &name,
                    &subscribers,
                    tips.as_deref(),
                    &mut dedup,
                    message.get("params").cloned().unwrap_or(Value::Null),
                )
                .await;
            }
        }
    }
    .boxed())
}

async fn deliver(
    name: &str,
    subscribers: &[String],
    tips: Option<&str>,
    dedup: &mut VecDeque<String>,
    params: Value,
) {
    if let Some(key) = params.get("dedup").and_then(Value::as_str) {
        if dedup.iter().any(|seen| seen == key) {
            return;
        }
        dedup.push_back(key.to_string());
        while dedup.len() > DEDUP {
            dedup.pop_front();
        }
    }
    let content: Vec<ContentBlock> = match params.get("content").cloned() {
        Some(value) => serde_json::from_value(value).unwrap_or_default(),
        None => Vec::new(),
    };
    if content.is_empty() {
        return;
    }
    let who = params.get("sender").cloned().unwrap_or(Value::Null);
    let conversation = who
        .get("conversation")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let from = who.get("from").and_then(Value::as_str).unwrap_or_default();
    let display = who.get("display").and_then(Value::as_str);
    let who_label = display.unwrap_or(from);
    let mut extra = Extra::new();
    extra.insert(
        "source".into(),
        Value::String(format!("{name}:{who_label}")),
    );
    extra.insert("conversation".into(), Value::String(conversation.clone()));
    if let Some(tips) = tips {
        extra.insert("tips".into(), Value::String(tips.to_string()));
    }
    if let Some(Value::Object(object)) = params.get("extra") {
        for (key, value) in object {
            if key != "source" {
                extra.insert(key.clone(), value.clone());
            }
        }
    }
    for subscriber in subscribers {
        let Some(item) = crate::post_to_agent(PostRequest {
            id: subscriber.clone(),
            content: content.clone(),
            extra_json: (!extra.is_empty())
                .then(|| serde_json::to_string(&extra).unwrap_or_default()),
            notification: false,
        })
        .await
        .ok() else {
            continue;
        };
        let item = item.as_str();
        let already_finished = {
            FINISHED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .rev()
                .find(|(id, _)| id == item)
                .map(|(_, status)| status.clone())
        };
        if let Some(status) = already_finished {
            let _ = send_reply(subscriber, item, &status, name, &conversation, from).await;
            continue;
        }
        let taken = ACTIVE_ITEMS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(subscriber.as_str())
            .is_some_and(|active| active == item);
        {
            let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            if pending.len() >= PENDING_MAX {
                let oldest = pending.keys().next().cloned();
                if let Some(key) = oldest {
                    pending.remove(&key);
                }
            }
            pending.insert(
                item.to_string(),
                PendingReply {
                    agent_id: subscriber.clone(),
                    source: name.to_string(),
                    conversation: conversation.clone(),
                    from: from.to_string(),
                    taken,
                },
            );
        }
    }
}

/// Reacts to `ride-std::agent::event`: marks dispatched items taken on
/// `UserPrompt` and sends `inbox/reply` back to the owning source on idle.
pub(crate) async fn on_agent_event(frame: &[u8]) -> Result<(), String> {
    let Ok(event) = serde_json::from_slice::<AgentEvent>(frame) else {
        return Ok(());
    };
    match event {
        AgentEvent::UserPrompt(ev) => {
            if let Some(inbox_id) = ev.inbox_id {
                ACTIVE_ITEMS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(ev.agent_id, inbox_id.clone());
                if let Some(pending) = PENDING
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&inbox_id)
                {
                    pending.taken = true;
                }
            }
        }
        AgentEvent::StatusChanged(ev) => {
            if matches!(ev.status, Status::Answering | Status::Compacting) {
                return Ok(());
            }
            if let Some(item) = ACTIVE_ITEMS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ev.agent_id)
            {
                let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
                if fin.len() >= FINISHED_CAP {
                    fin.pop_front();
                }
                fin.push_back((item, ev.status.clone()));
            }
            let due: Vec<(String, PendingReply)> = {
                let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
                let keys: Vec<String> = pending
                    .iter()
                    .filter(|(_, p)| p.agent_id == ev.agent_id && p.taken)
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.into_iter()
                    .filter_map(|k| pending.remove(&k).map(|p| (k, p)))
                    .collect()
            };
            for (item_id, pending) in due {
                let _ = send_reply(
                    &ev.agent_id,
                    &item_id,
                    &ev.status,
                    &pending.source,
                    &pending.conversation,
                    &pending.from,
                )
                .await;
            }
        }
        AgentEvent::AgentDeleted(id) => {
            ACTIVE_ITEMS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            PENDING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|_, p| p.agent_id != id);
        }
        _ => {}
    }
    Ok(())
}

async fn send_reply(
    agent_id: &str,
    item_id: &str,
    status: &Status,
    source: &str,
    conversation: &str,
    from: &str,
) -> Result<(), String> {
    if !matches!(status, Status::Idle) {
        return Ok(());
    }
    let answer = crate::history_last_answer(agent_id)
        .await
        .unwrap_or_default();
    let reply = json!({
        "jsonrpc": "2.0",
        "method": "inbox/reply",
        "params": {
            "item": item_id,
            "conversation": conversation,
            "from": from,
            "content": [{ "type": "text", "text": answer }],
        }
    });
    let sender = REPLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(source)
        .cloned()
        .ok_or("the source is no longer running")?;
    sender
        .send(reply.to_string())
        .await
        .map_err(|_| "source stdin closed".to_string())
}

#[derive(Default)]
struct Backoff {
    attempt: u32,
}

impl Backoff {
    fn reset(&mut self) {
        self.attempt = 0;
    }
    fn bump(&mut self) {
        self.attempt = self.attempt.saturating_add(1);
    }
    fn next(&self) -> Duration {
        let shift = self.attempt.saturating_sub(1).min(6);
        BACKOFF_BASE.saturating_mul(1u32 << shift).min(BACKOFF_MAX)
    }
}

#[derive(Default)]
struct LineBuffer {
    pending: String,
}

impl LineBuffer {
    fn push(&mut self, chunk: &str) -> Vec<String> {
        self.pending.push_str(chunk);
        let mut lines = Vec::new();
        let mut start = 0;
        while let Some(pos) = self.pending[start..].find('\n') {
            let end = start + pos;
            let line = self.pending[start..end].trim_end_matches('\r');
            if !line.trim().is_empty() {
                lines.push(line.to_string());
            }
            start = end + 1;
        }
        if start > 0 {
            self.pending.drain(..start);
        }
        if self.pending.len() > MAX_LINE {
            self.pending.clear();
        }
        lines
    }

    fn finish(&mut self) -> Option<String> {
        let trimmed = self.pending.trim_end_matches('\r');
        let result = (!trimmed.trim().is_empty()).then(|| trimmed.to_string());
        self.pending.clear();
        result
    }
}

/// Frames a raw process-event stream into lines on stdout, passing other
/// events through. Moved whole from the original `sources/stdio.rs`.
fn line_framed(mut events: BoxStream<'static, ProcessEvent>) -> BoxStream<'static, ProcessEvent> {
    Box::pin(async_stream::stream! {
        let mut buffer = LineBuffer::default();
        while let Some(event) = events.next().await {
            match event {
                ProcessEvent::Stdout(chunk) => {
                    for line in buffer.push(&chunk) {
                        yield ProcessEvent::Stdout(line);
                    }
                }
                other => yield other,
            }
        }
        if let Some(line) = buffer.finish() {
            yield ProcessEvent::Stdout(line);
        }
    })
}
