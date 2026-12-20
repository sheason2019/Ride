//! Stdio JSON-RPC supervisor: runs each configured source as a host process,
//! forwards `inbox/submit` to subscribed agents over `ride-std::agent::api`,
//! and writes `inbox/reply` / `inbox/send` back on stdin.

use crate::config::SourceConfig;
use crate::ride::kernel::process::{self, ProcessEvent, SpawnRequest};
use crate::ride::std_agent::api::PostRequest;
use crate::ride::std_agent::events::{AgentEvent, Status};
use crate::ride::std_provider::types::{Base64Image, ContentBlock, ImageSource};
use futures::channel::mpsc;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use wit_bindgen::rt::async_support::{JoinHandle, StreamReader, spawn_local};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const STABLE: Duration = Duration::from_secs(60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const DEDUP: usize = 2048;
const REPLY_BUFFER: usize = 64;
const MAX_LINE: usize = 16 * 1024 * 1024;
const PENDING_MAX: usize = 8192;
const FINISHED_CAP: usize = 128;

type Supervised = (String, JoinHandle<()>);

static REPLIES: LazyLock<Mutex<HashMap<String, mpsc::Sender<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RUNNING: LazyLock<Mutex<HashMap<String, Supervised>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static PENDING: LazyLock<Mutex<PendingTable>> = LazyLock::new(|| Mutex::new(PendingTable::empty()));
static FINISHED: LazyLock<Mutex<VecDeque<(String, Status)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

async fn sleep(dur: Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}

async fn wait_within<F: Future>(dur: Duration, fut: F) -> Option<F::Output> {
    match futures::future::select(std::pin::pin!(fut), std::pin::pin!(sleep(dur))).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

fn backoff_delay(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(6);
    BACKOFF_BASE.saturating_mul(1u32 << shift).min(BACKOFF_MAX)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingReply {
    item_id: String,
    agent_id: String,
    source: String,
    conversation: String,
    from: String,
}

// ponytail: linear VecDeque scan capped at PENDING_MAX; add an index map only
// if concurrent in-flight IM turns exceed thousands.
struct PendingTable {
    path: Option<PathBuf>,
    entries: VecDeque<PendingReply>,
}

impl PendingTable {
    fn empty() -> Self {
        Self {
            path: None,
            entries: VecDeque::new(),
        }
    }

    fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            entries,
        }
    }

    fn insert(&mut self, reply: PendingReply) {
        self.entries.retain(|e| e.item_id != reply.item_id);
        while self.entries.len() >= PENDING_MAX {
            self.entries.pop_front();
        }
        self.entries.push_back(reply);
        self.save();
    }

    fn remove(&mut self, item_id: &str) -> Option<PendingReply> {
        let pos = self.entries.iter().position(|e| e.item_id == item_id)?;
        let removed = self.entries.remove(pos);
        self.save();
        removed
    }

    fn retain_other_agents(&mut self, agent_id: &str) {
        let before = self.entries.len();
        self.entries.retain(|e| e.agent_id != agent_id);
        if self.entries.len() != before {
            self.save();
        }
    }

    fn save(&self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(bytes) = serde_json::to_vec(&self.entries) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if std::fs::write(&temp, &bytes).is_ok() {
            let _ = std::fs::rename(&temp, path);
        }
    }
}

pub(crate) fn init_pending(path: impl Into<PathBuf>) {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = PendingTable::open(path);
}

pub(crate) fn reconcile(sources: BTreeMap<String, SourceConfig>) {
    let desired: HashMap<String, String> = sources
        .iter()
        .filter(|(_, s)| s.enabled)
        .map(|(n, s)| {
            (
                n.clone(),
                serde_json::to_string(&(n, s)).unwrap_or_default(),
            )
        })
        .collect();
    let stale: Vec<String> = RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(id, (fp, _))| desired.get(*id).is_none_or(|want| want != fp))
        .map(|(id, _)| id.clone())
        .collect();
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

pub(crate) fn stop_all() {
    for (_, (_, mut guard)) in RUNNING.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        guard.cancel();
    }
    REPLIES.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

async fn supervise(name: String, source: SourceConfig) {
    let mut attempt = 0u32;
    loop {
        let began = Instant::now();
        match wait_within(CONNECT_TIMEOUT, start(&name, &source)).await {
            Some(Ok((mut events, mut buf))) => {
                let mut dedup = VecDeque::new();
                while let Some(text) = next_line(&mut events, &mut buf, &name).await {
                    let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                        eprintln!("source `{name}`: unreadable line: {text}");
                        continue;
                    };
                    if msg.get("method").and_then(Value::as_str) == Some("inbox/submit") {
                        deliver(
                            &name,
                            &source.subscribers,
                            source.tips.as_deref(),
                            &mut dedup,
                            msg.get("params").cloned().unwrap_or(Value::Null),
                        )
                        .await;
                    }
                }
                attempt = if began.elapsed() >= STABLE {
                    0
                } else {
                    attempt.saturating_add(1)
                };
            }
            Some(Err(err)) => {
                eprintln!("source `{name}`: {err}");
                attempt = attempt.saturating_add(1);
            }
            None => {
                eprintln!(
                    "source `{name}`: no answer within {}s",
                    CONNECT_TIMEOUT.as_secs()
                );
                attempt = attempt.saturating_add(1);
            }
        }
        sleep(backoff_delay(attempt)).await;
    }
}

async fn start(
    name: &str,
    source: &SourceConfig,
) -> Result<(StreamReader<ProcessEvent>, LineBuffer), String> {
    let (mut writer, reader) = crate::wit_stream::new::<String>();
    let (mut replies, mut inbox) = mpsc::channel::<String>(REPLY_BUFFER);
    REPLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_string(), replies.clone());
    spawn_local(async move {
        while let Some(line) = inbox.next().await {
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
    .map_err(|err| match err {
        process::SpawnError::Forbidden(m) | process::SpawnError::Failed(m) => m,
    })?;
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
    let mut buf = LineBuffer::default();
    let first = wait_within(
        Duration::from_secs(10),
        next_line(&mut events, &mut buf, name),
    )
    .await
    .ok_or_else(|| format!("source `{name}` did not answer initialize"))?
    .ok_or_else(|| format!("source `{name}` closed during initialize"))?;
    let reply: Value = serde_json::from_str(&first).map_err(|e| e.to_string())?;
    if reply.get("error").is_some() || reply.get("result").is_none() {
        return Err(format!("source `{name}` refused initialize"));
    }
    Ok((events, buf))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireBlock {
    Text {
        text: String,
    },
    Image {
        #[serde(default)]
        url: Option<String>,
        #[serde(default, alias = "mime_type")]
        media_type: Option<String>,
        #[serde(default)]
        data: Option<String>,
    },
}

pub(crate) fn parse_inbound_content(value: &Value) -> Result<Vec<ContentBlock>, String> {
    let blocks: Vec<WireBlock> =
        serde_json::from_value(value.clone()).map_err(|e| format!("invalid content: {e}"))?;
    blocks
        .into_iter()
        .map(|block| match block {
            WireBlock::Text { text } => Ok(ContentBlock::Text(text)),
            WireBlock::Image { url: Some(url), .. } if !url.trim().is_empty() => {
                Ok(ContentBlock::Image(ImageSource::Url(url)))
            }
            WireBlock::Image {
                media_type: Some(media_type),
                data: Some(data),
                ..
            } if !media_type.trim().is_empty() && !data.is_empty() => {
                Ok(ContentBlock::Image(ImageSource::Base64(Base64Image {
                    media_type,
                    data,
                })))
            }
            WireBlock::Image { .. } => {
                Err("image block requires `url` or (`media_type` + `data`)".into())
            }
        })
        .collect()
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
        if dedup.len() > DEDUP {
            dedup.pop_front();
        }
    }
    let mut content = match parse_inbound_content(params.get("content").unwrap_or(&Value::Null)) {
        Ok(blocks) if !blocks.is_empty() => blocks,
        Ok(_) => {
            eprintln!("source `{name}`: ignored empty inbox/submit");
            return;
        }
        Err(err) => {
            eprintln!("source `{name}`: invalid inbox/submit content: {err}");
            return;
        }
    };
    let who = &params["sender"];
    let conversation = who["conversation"].as_str().unwrap_or_default();
    let from = who["from"].as_str().unwrap_or_default();
    let who_label = who["display"].as_str().unwrap_or(from);
    let mut extra: BTreeMap<String, Value> = BTreeMap::from([
        ("via".into(), json!("sources")),
        ("source".into(), json!(format!("{name}:{who_label}"))),
    ]);
    let mut tags = vec![format!("[source: {name}:{who_label}]")];
    if !conversation.is_empty() {
        tags.push(format!("[conversation: {conversation}]"));
    }
    if let Some(tips) = tips {
        tags.push(format!("[tips: {tips}]"));
    }
    if let Some(obj) = params.get("extra").and_then(Value::as_object) {
        for (k, v) in obj {
            if matches!(k.as_str(), "source" | "via") {
                continue;
            }
            if k == "time" {
                if let Some(ts) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    extra.insert("time".into(), json!(ts));
                }
                continue;
            }
            let rendered = v
                .as_str()
                .map_or_else(|| v.to_string(), |s| s.trim().into());
            if !rendered.is_empty() {
                tags.push(format!("[{k}: {rendered}]"));
            }
        }
    }
    content.insert(0, ContentBlock::Info(tags.join(" ")));
    let extra_json = serde_json::to_string(&extra).ok();
    for subscriber in subscribers {
        let resolved_id = match crate::resolve_agent_id(subscriber).await {
            Ok(id) => id,
            Err(err) => {
                eprintln!("source `{name}`: cannot resolve subscriber `{subscriber}`: {err}");
                continue;
            }
        };
        let item = match crate::post_to_agent(PostRequest {
            id: resolved_id.clone(),
            content: content.clone(),
            extra_json: extra_json.clone(),
            notification: false,
        })
        .await
        {
            Ok(item) => item,
            Err(err) => {
                eprintln!("source `{name}`: failed to post to agent `{resolved_id}`: {err}");
                continue;
            }
        };
        let already_finished = {
            let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
            fin.iter()
                .rposition(|(id, _)| id == &item)
                .and_then(|pos| fin.remove(pos))
                .map(|(_, status)| status)
        };
        if let Some(status) = already_finished {
            let _ = send_reply(&resolved_id, &item, &status, name, conversation, from).await;
        } else {
            PENDING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(PendingReply {
                    item_id: item,
                    agent_id: resolved_id,
                    source: name.to_string(),
                    conversation: conversation.to_string(),
                    from: from.to_string(),
                });
        }
    }
}

pub(crate) async fn on_agent_event(frame: &[u8]) -> Result<(), String> {
    let Ok(event) = serde_json::from_slice::<AgentEvent>(frame) else {
        return Ok(());
    };
    match event {
        AgentEvent::StatusChanged(ev)
            if !matches!(ev.status, Status::Answering | Status::Compacting) =>
        {
            let Some(item_id) = ev.inbox_id else {
                return Ok(());
            };
            let pending = PENDING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&item_id);
            match pending {
                Some(p) => {
                    let _ = send_reply(
                        &ev.agent_id,
                        &item_id,
                        &ev.status,
                        &p.source,
                        &p.conversation,
                        &p.from,
                    )
                    .await;
                }
                None => {
                    let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
                    if fin.len() >= FINISHED_CAP {
                        fin.pop_front();
                    }
                    fin.push_back((item_id, ev.status));
                }
            }
        }
        AgentEvent::AgentDeleted(id) => PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain_other_agents(&id),
        _ => {}
    }
    Ok(())
}

async fn write_to_source(source: &str, payload: &Value) -> Result<(), String> {
    let mut sender = REPLIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(source)
        .cloned()
        .ok_or_else(|| format!("source `{source}` is not running"))?;
    sender
        .send(payload.to_string())
        .await
        .map_err(|_| format!("source `{source}` stdin closed"))
}

pub(crate) async fn send_message(
    source: &str,
    conversation: Option<&str>,
    to: Option<&str>,
    text: &str,
) -> Result<(), String> {
    write_to_source(
        source,
        &json!({
            "jsonrpc": "2.0",
            "method": "inbox/send",
            "params": {
                "conversation": conversation.unwrap_or_default(),
                "to": to.unwrap_or_default(),
                "content": [{ "type": "text", "text": text }],
            }
        }),
    )
    .await
}

async fn send_reply(
    agent_id: &str,
    item_id: &str,
    status: &Status,
    source: &str,
    conversation: &str,
    from: &str,
) -> Result<(), String> {
    let (status_str, error, answer) = match status {
        Status::Idle => (
            "ok",
            None,
            crate::history_last_answer(agent_id)
                .await
                .unwrap_or_default(),
        ),
        Status::Interrupted => ("interrupted", None, String::new()),
        Status::Failed(reason) => ("failed", Some(reason.as_str()), String::new()),
        Status::Answering | Status::Compacting => return Ok(()),
    };
    let content = if answer.is_empty() {
        json!([])
    } else {
        json!([{ "type": "text", "text": answer }])
    };
    let mut params = serde_json::json!({
        "item": item_id,
        "status": status_str,
        "conversation": conversation,
        "from": from,
        "content": content,
    });
    if let Some(err) = error {
        params["error"] = json!(err);
    }
    write_to_source(
        source,
        &json!({ "jsonrpc": "2.0", "method": "inbox/reply", "params": params }),
    )
    .await
}

#[derive(Default)]
struct LineBuffer {
    pending: String,
    ready: VecDeque<String>,
}

impl LineBuffer {
    fn push(&mut self, chunk: &str) {
        self.pending.push_str(chunk);
        let mut start = 0;
        while let Some(pos) = self.pending[start..].find('\n') {
            let line = self.pending[start..start + pos].trim_end_matches('\r');
            if !line.trim().is_empty() {
                self.ready.push_back(line.to_string());
            }
            start += pos + 1;
        }
        if start > 0 {
            self.pending.drain(..start);
        }
        if self.pending.len() > MAX_LINE {
            self.pending.clear();
        }
    }

    fn next(&mut self) -> Option<String> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Option<String> {
        let trimmed = self.pending.trim_end_matches('\r');
        let last = (!trimmed.trim().is_empty()).then(|| trimmed.to_string());
        self.pending.clear();
        last
    }
}

async fn next_line(
    events: &mut StreamReader<ProcessEvent>,
    buf: &mut LineBuffer,
    name: &str,
) -> Option<String> {
    loop {
        if let Some(line) = buf.next() {
            return Some(line);
        }
        match events.next().await {
            Some(ProcessEvent::Stdout(chunk)) => buf.push(&chunk),
            Some(ProcessEvent::Stderr(line)) => eprintln!("source `{name}`: {line}"),
            _ => {
                eprintln!("source `{name}`: process closed");
                return buf.finish();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_inbound_content_validates_wire_blocks() {
        let text = parse_inbound_content(&json!([{ "type": "text", "text": "hello from lark" }]))
            .expect("text block");
        assert!(matches!(text.as_slice(), [ContentBlock::Text(t)] if t == "hello from lark"));

        let img_url =
            parse_inbound_content(&json!([{ "type": "image", "url": "https://x/a.png" }]))
                .expect("image url");
        assert!(matches!(
            img_url.as_slice(),
            [ContentBlock::Image(ImageSource::Url(u))] if u == "https://x/a.png"
        ));

        let img_b64 = parse_inbound_content(&json!([{
            "type": "image",
            "mime_type": "image/png",
            "data": "aGVsbG8="
        }]))
        .expect("image base64");
        assert!(matches!(
            img_b64.as_slice(),
            [ContentBlock::Image(ImageSource::Base64(b))]
                if b.media_type == "image/png" && b.data == "aGVsbG8="
        ));

        assert!(parse_inbound_content(&json!([{ "type": "unknown" }])).is_err());
        assert!(parse_inbound_content(&json!([{ "type": "image" }])).is_err());
        assert!(parse_inbound_content(&json!("raw string")).is_err());
    }

    #[test]
    fn pending_table_persists_across_reloads_and_retains_other_agents() {
        let path = std::env::temp_dir().join(format!(
            "ride-sources-pending-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        {
            let mut table = PendingTable::open(&path);
            table.insert(PendingReply {
                item_id: "item-1".into(),
                agent_id: "agent-a".into(),
                source: "lark".into(),
                conversation: "oc_1".into(),
                from: "ou_1".into(),
            });
            table.insert(PendingReply {
                item_id: "item-2".into(),
                agent_id: "agent-b".into(),
                source: "dingtalk".into(),
                conversation: "cid_2".into(),
                from: "u_2".into(),
            });
        }

        let mut reloaded = PendingTable::open(&path);
        assert_eq!(reloaded.entries.len(), 2);
        let removed = reloaded.remove("item-1").expect("item-1 restored");
        assert_eq!(removed.source, "lark");

        reloaded.retain_other_agents("agent-b");
        let after = PendingTable::open(&path);
        assert!(after.entries.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn line_buffer_handles_chunk_boundaries_and_crlf() {
        let mut buf = LineBuffer::default();
        buf.push("{\"a\":1");
        assert!(buf.next().is_none());
        buf.push("}\r\n\n{\"b\":2}\n");
        assert_eq!(buf.next().as_deref(), Some("{\"a\":1}"));
        assert_eq!(buf.next().as_deref(), Some("{\"b\":2}"));
        assert!(buf.next().is_none());
        buf.push("tail");
        assert_eq!(buf.finish().as_deref(), Some("tail"));
    }
}
