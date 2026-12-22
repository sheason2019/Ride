//! Bidirectional MCP inbox dialect (`inbox/submit`, `inbox/reply`, `inbox/send`).
//! Shares the same MCP server sessions and `subscribers`/`tips` config as tools.

use crate::ride::std_agent::api::PostRequest;
use crate::ride::std_agent::events::{AgentEvent, Status};
use crate::ride::std_provider::types::{Base64Image, ContentBlock, ImageSource};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

pub(crate) const DEDUP_CAP: usize = 2048;
const MAX_LINE: usize = 16 * 1024 * 1024;
const PENDING_MAX: usize = 8192;
const FINISHED_CAP: usize = 128;

static PENDING: LazyLock<Mutex<PendingTable>> = LazyLock::new(|| Mutex::new(PendingTable::empty()));
static FINISHED: LazyLock<Mutex<VecDeque<(String, Status)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingReply {
    item_id: String,
    agent_id: String,
    #[serde(alias = "source")]
    server: String,
    conversation: String,
    from: String,
}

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

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireBlock {
    Text {
        text: String,
    },
    Image {
        #[serde(default)]
        url: Option<String>,
        #[serde(default, alias = "mime_type", alias = "mimeType")]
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

pub(crate) fn record_dedup(dedup: &mut VecDeque<String>, params: &Value) -> bool {
    let Some(key) = params.get("dedup").and_then(Value::as_str) else {
        return true;
    };
    if dedup.iter().any(|seen| seen == key) {
        return false;
    }
    dedup.push_back(key.to_string());
    if dedup.len() > DEDUP_CAP {
        dedup.pop_front();
    }
    true
}

pub(crate) async fn deliver_inbound(
    server_name: &str,
    subscribers: &[String],
    tips: Option<&str>,
    params: Value,
) {
    let mut content = match parse_inbound_content(params.get("content").unwrap_or(&Value::Null)) {
        Ok(blocks) if !blocks.is_empty() => blocks,
        Ok(_) => {
            eprintln!("mcp `{server_name}`: ignored empty inbox/submit");
            return;
        }
        Err(err) => {
            eprintln!("mcp `{server_name}`: invalid inbox/submit content: {err}");
            return;
        }
    };
    let who = &params["sender"];
    let conversation = who["conversation"].as_str().unwrap_or_default();
    let from = who["from"].as_str().unwrap_or_default();
    let who_label = who["display"].as_str().unwrap_or(from);
    let mut extra: BTreeMap<String, Value> = BTreeMap::from([
        ("via".into(), json!("mcp")),
        ("source".into(), json!(format!("{server_name}:{who_label}"))),
    ]);
    let mut tags = vec![format!("[source: {server_name}:{who_label}]")];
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
                eprintln!("mcp `{server_name}`: cannot resolve subscriber `{subscriber}`: {err}");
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
                eprintln!("mcp `{server_name}`: failed to post to agent `{resolved_id}`: {err}");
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
            send_reply(
                &resolved_id,
                &item,
                &status,
                server_name,
                conversation,
                from,
            )
            .await;
        } else {
            PENDING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(PendingReply {
                    item_id: item,
                    agent_id: resolved_id,
                    server: server_name.to_string(),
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
                    send_reply(
                        &ev.agent_id,
                        &item_id,
                        &ev.status,
                        &p.server,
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

pub(crate) fn build_inbox_send(conversation: Option<&str>, to: Option<&str>, text: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "inbox/send",
        "params": {
            "conversation": conversation.unwrap_or_default(),
            "to": to.unwrap_or_default(),
            "content": [{ "type": "text", "text": text }],
        }
    })
}

async fn send_reply(
    agent_id: &str,
    item_id: &str,
    status: &Status,
    server: &str,
    conversation: &str,
    from: &str,
) {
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
        Status::Answering | Status::Compacting => return,
    };
    let content = if answer.is_empty() {
        json!([])
    } else {
        json!([{ "type": "text", "text": answer }])
    };
    let mut params = json!({
        "item": item_id,
        "status": status_str,
        "conversation": conversation,
        "from": from,
        "content": content,
    });
    if let Some(err) = error {
        params["error"] = json!(err);
    }
    let payload = json!({ "jsonrpc": "2.0", "method": "inbox/reply", "params": params });
    if let Err(err) = crate::supervisor::send_notification(server, payload).await {
        eprintln!("mcp `{server}`: failed to send inbox/reply: {err}");
    }
}

#[derive(Default)]
pub(crate) struct LineBuffer {
    pending: String,
    ready: VecDeque<String>,
}

impl LineBuffer {
    pub(crate) fn push(&mut self, chunk: &str) {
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

    pub(crate) fn next(&mut self) -> Option<String> {
        self.ready.pop_front()
    }

    pub(crate) fn finish(&mut self) -> Option<String> {
        let trimmed = self.pending.trim_end_matches('\r');
        let last = (!trimmed.trim().is_empty()).then(|| trimmed.to_string());
        self.pending.clear();
        last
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
            "mimeType": "image/png",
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
    fn pending_table_persists_and_reads_legacy_source_alias() {
        let path = std::env::temp_dir().join(format!(
            "ride-mcp-pending-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(
            &path,
            serde_json::to_vec(&json!([{
                "item_id": "item-legacy",
                "agent_id": "agent-a",
                "source": "lark",
                "conversation": "oc_1",
                "from": "ou_1"
            }]))
            .unwrap(),
        )
        .unwrap();
        let mut reloaded = PendingTable::open(&path);
        assert_eq!(reloaded.entries.len(), 1);
        assert_eq!(reloaded.remove("item-legacy").unwrap().server, "lark");

        reloaded.insert(PendingReply {
            item_id: "item-2".into(),
            agent_id: "agent-b".into(),
            server: "dingtalk".into(),
            conversation: "cid_2".into(),
            from: "u_2".into(),
        });
        reloaded.retain_other_agents("agent-b");
        assert!(PendingTable::open(&path).entries.is_empty());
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
