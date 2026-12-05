//! Conversation documents as a test reads them: the daemon's live
//! conversation over its own WebSocket, falling back to `snapshot.json`
//! when no daemon is listening.

use std::path::Path;
use std::time::Duration;

use futures::StreamExt;
use ride_kernel::socket::ClientSocket;
use ride_kernel::{ClientCredential, RidePaths};
use serde_json::{Value, json};

/// The whole conversation of `agent_id`, normalized for test assertions.
pub async fn conversation_doc(home: &Path, url: &str, agent_id: &str) -> Value {
    let raw = live_doc(home, url, agent_id)
        .await
        .unwrap_or_else(|| snapshot_doc(home, agent_id));
    let entries: Vec<Value> = raw["records"]
        .as_array()
        .into_iter()
        .flatten()
        .map(normalize_entry)
        .collect();
    let inbox: Vec<Value> = raw["inbox"].as_array().cloned().unwrap_or_default();
    let inbox_entries: Vec<Value> = inbox
        .iter()
        .map(|entry| {
            json!({
                "id": entry["id"],
                "taken": !entry["taken"].is_null(),
            })
        })
        .collect();
    let inbox_lines: Vec<Value> = inbox
        .iter()
        .map(|entry| {
            let blocks: Vec<Value> = entry["content"]
                .as_array()
                .into_iter()
                .flatten()
                .map(normalize_block)
                .collect();
            json!({ "text": blocks_text(&Value::Array(blocks)) })
        })
        .collect();
    json!({
        "state": normalize_status(&raw["state"]),
        "entries": entries,
        "inbox_entries": inbox_entries,
        "inbox_lines": inbox_lines,
    })
}

fn normalize_status(status: &Value) -> Value {
    match status {
        Value::String(s) => match s.as_str() {
            "Idle" => json!("idle"),
            "Answering" => json!("answering"),
            "Compacting" => json!("compacting"),
            "Interrupted" => json!("interrupted"),
            _ => Value::Null,
        },
        Value::Object(obj) if obj.contains_key("Failed") => json!("interrupted"),
        _ => Value::Null,
    }
}

fn normalize_entry(entry: &Value) -> Value {
    let state = match entry["state"].as_str() {
        Some("Writing") => "writing",
        Some("Cut") => "cut",
        _ => "done",
    };
    let mut source = Value::Null;
    let mut blocks = Vec::new();
    let prompt = if let Some(p) = entry["prompt"].get("Provider") {
        let role = match p["role"].as_str() {
            Some("User") => "user",
            Some("Assistant") => "assistant",
            Some("ToolResult") => "tool_result",
            Some("System") => "system",
            _ => "",
        };
        let extra: Value = p["extra_json"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
        source = extra["source"].clone();
        blocks = p["content"]
            .as_array()
            .into_iter()
            .flatten()
            .map(normalize_block)
            .collect();
        json!({ "kind": "provider", "role": role, "extra": extra })
    } else if let Some(c) = entry["prompt"].get("Compaction") {
        blocks = c["content"]
            .as_array()
            .into_iter()
            .flatten()
            .map(normalize_block)
            .collect();
        json!({ "kind": "compaction", "kept_from": c["kept_from"] })
    } else if let Some(n) = entry["prompt"].get("Notice") {
        if n.as_str() == Some("Interrupted") {
            json!({ "kind": "notice", "notice": "interrupted" })
        } else if let Some(msg) = n.get("Failed") {
            json!({ "kind": "notice", "notice": "failed", "message": msg })
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };
    json!({
        "id": entry["id"],
        "state": state,
        "source": source,
        "prompt": prompt,
        "blocks": blocks,
    })
}

fn normalize_block(block: &Value) -> Value {
    if let Some(text) = block["Text"].as_str() {
        json!({ "type": "text", "text": text })
    } else if let Some(t) = block.get("Thinking") {
        json!({ "type": "thinking", "text": t["text"], "signature": t["signature"] })
    } else if let Some(c) = block.get("ToolCall") {
        json!({ "type": "tool_call", "id": c["id"], "name": c["name"] })
    } else if let Some(r) = block.get("ToolResult") {
        let blocks: Vec<Value> = r["content"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| {
                if let Some(text) = item["Text"].as_str() {
                    json!({ "type": "text", "text": text })
                } else {
                    item.clone()
                }
            })
            .collect();
        json!({
            "type": "tool_result",
            "tool_use_id": r["tool_use_id"],
            "name": r["name"],
            "is_error": r["is_error"],
            "blocks": blocks,
        })
    } else {
        block.clone()
    }
}

/// The live document, when a daemon answers: receives `snapshot` + `ready`.
async fn live_doc(home: &Path, url: &str, agent_id: &str) -> Option<Value> {
    let paths = RidePaths::new(home.to_path_buf());
    let token = ClientCredential::key(&paths).ok()?.token().ok()?;
    let ws = url.replacen("http", "ws", 1);
    let ws_url = format!("{ws}/api/agents/{agent_id}/events");
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let uid = format!(
        "live-test@{agent_id}-{}",
        SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    let headers = [
        (
            "Cookie".to_string(),
            format!("{}={token}", ride_kernel::SESSION_COOKIE),
        ),
        ("x-ride-connect-uid".to_string(), uid.clone()),
    ];
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut frames, outbound, _) = ClientSocket::new()
            .connect_ws(&ws_url, &headers)
            .await
            .ok()?;
        let subscribe = serde_json::json!({ "id": agent_id, "query": "" }).to_string();
        let frame = serde_json::json!({
            "channel": "agent-events",
            "source": uid,
            "value": subscribe,
        });
        let _ = outbound.send(frame.to_string()).await;
        let mut data = None;
        loop {
            let text = frames.next().await?.ok()?;
            let outer: Value = serde_json::from_str(&text).ok()?;
            let frame: Value = serde_json::from_str(outer["value"].as_str()?).ok()?;
            match frame["type"].as_str() {
                Some("snapshot") => data = Some(frame["data"].clone()),
                Some("ready") => return data,
                _ => {}
            }
        }
    })
    .await
    .ok()?
}

/// The snapshot the daemon last wrote: what a stopped daemon leaves behind.
fn snapshot_doc(home: &Path, agent_id: &str) -> Value {
    let path = RidePaths::new(home.to_path_buf())
        .bundle_sandbox("ride-std")
        .join("agents")
        .join(agent_id)
        .join("conversation/snapshot.json");
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}))
}

/// The words a list of content blocks carries.
pub fn blocks_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
