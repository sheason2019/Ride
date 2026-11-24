//! The stdio supervisor, moved whole from `workspace/sources/{mod,stdio}.rs`.
//! It runs each configured source as a host process, handshakes JSON-RPC on
//! its stdin, delivers `inbox/submit` into subscribed agents through the
//! core's controlled agent-ops API, and writes their settled answers back.
//! Timers and tasks come from the shared guest runtime, not a host shim.

use crate::config::SourceConfig;
use crate::ride::kernel::process::{self, ProcessEvent, SpawnRequest};
use futures::{FutureExt, future::BoxFuture};
use ride_std_core::rt::{AbortGuard, spawn_abortable};
use ride_std_core::types::{AgentOpsRequest, ContentBlock, Extra};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub(crate) const REPLY_CHANNEL: &str = "ride-mod-sources::reply-ready";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const STABLE: Duration = Duration::from_secs(60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const DEDUP: usize = 2048;
const REPLY_BUFFER: usize = 64;

/// Source name -> the stdin writer for its process. The reply callback uses it
/// to write `inbox/reply` back once a delivered turn settles.
static REPLIES: LazyLock<Mutex<HashMap<String, mpsc::Sender<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Source name -> its supervisor task and the config fingerprint it runs.
static RUNNING: LazyLock<Mutex<HashMap<String, (String, AbortGuard)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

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
        if let Some((_, guard)) = RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            guard.abort();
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
        let guard = spawn_abortable(supervise(name.clone(), source));
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name, (fp, guard));
    }
}

pub(crate) fn stop_all() {
    for (_, (_, guard)) in RUNNING.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        guard.abort();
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
        let started = crate::timeout(CONNECT_TIMEOUT, start(&name, &source)).await;
        match started {
            Ok(Ok(closed)) => {
                closed.await;
                if began.elapsed() >= STABLE {
                    backoff.reset();
                } else {
                    backoff.bump();
                }
            }
            Ok(Err(err)) => {
                eprintln!("source `{name}`: {err}");
                backoff.bump();
            }
            Err(()) => {
                eprintln!(
                    "source `{name}`: no answer within {}s",
                    CONNECT_TIMEOUT.as_secs()
                );
                backoff.bump();
            }
        }
        crate::sleep(backoff.next()).await;
    }
}

async fn start(name: &str, source: &SourceConfig) -> Result<BoxFuture<'static, ()>, String> {
    let (mut writer, reader) = crate::wit_stream::new::<String>();
    let (replies, mut inbox) = mpsc::channel::<String>(REPLY_BUFFER);
    REPLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_string(), replies.clone());
    wit_bindgen::rt::async_support::spawn_local(async move {
        while let Some(line) = inbox.recv().await {
            if writer.write_one(line).await.is_some() {
                break;
            }
        }
    });
    let mut events = process::spawn(
        SpawnRequest {
            command: source.command.clone(),
            args: source.args.clone(),
            env: source.env.clone().into_iter().collect(),
            cwd: None,
        },
        Some(reader),
    )
    .await
    .map_err(|err| err.message)?;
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
    let first = crate::timeout(Duration::from_secs(10), async {
        loop {
            match events.next().await? {
                ProcessEvent::Stdout(line) => return Some(line),
                ProcessEvent::Stderr(line) => eprintln!("source `{name}`: {line}"),
                _ => return None,
            }
        }
    })
    .await
    .map_err(|_| format!("source `{name}` did not answer initialize"))?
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
    let content_json = serde_json::to_string(&content).unwrap_or_else(|_| "[]".into());
    let extra_json = serde_json::to_string(&extra).unwrap_or_else(|_| "{}".into());
    for subscriber in subscribers {
        let posted = crate::ops(AgentOpsRequest::PostToAgent {
            agent_id: subscriber.clone(),
            content: content.clone(),
            extra: extra.clone(),
            notification: false,
        })
        .await
        .ok()
        .flatten();
        let Some(posted) = posted else {
            continue;
        };
        let Some(item) = posted.get("item_id").and_then(Value::as_str) else {
            continue;
        };
        let _ = crate::ops(AgentOpsRequest::WatchSubAgentFinish {
            agent_id: subscriber.clone(),
            item_id: item.to_string(),
            sink_channel: REPLY_CHANNEL.to_string(),
        })
        .await;
    }
    let _ = (content_json, extra_json);
}

/// Called when a `WatchSubAgentFinish` event lands: find the source that owns
/// this subscriber and write the JSON-RPC reply back into its stdin.
pub(crate) async fn on_reply(event: &Value) -> Result<(), String> {
    let agent_id = event.get("agent_id").and_then(Value::as_str).unwrap_or("");
    let status = event
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("failed");
    let sources = crate::config::load().await?;
    let name = sources
        .iter()
        .find(|(_, source)| source.subscribers.iter().any(|id| id == agent_id))
        .map(|(name, _)| name.clone())
        .ok_or("no source owns this subscriber")?;
    if status != "idle" {
        return Ok(());
    }
    let answer = event.get("answer").and_then(Value::as_str).unwrap_or("");
    let reply = json!({
        "jsonrpc": "2.0",
        "method": "inbox/reply",
        "params": {
            "item": event.get("item_id"),
            "agent": agent_id,
            "content": [{ "type": "text", "text": answer }],
        }
    });
    let sender = REPLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&name)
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
