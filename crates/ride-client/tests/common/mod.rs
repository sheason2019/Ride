#![allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]

//! Conversation documents as a test reads them: the daemon's live
//! conversation over its own WebSocket, falling back to `conversation.db`
//! when no daemon is listening.

use std::collections::BTreeMap;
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
    let p = &entry["prompt"];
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
    let source = extra["source"].clone();
    let blocks: Vec<Value> = p["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(normalize_block)
        .collect();
    let prompt = match extra["kind"].as_str() {
        Some("compaction") => json!({
            "kind": "compaction",
            "kept_from": extra["kept_from"],
        }),
        Some("notice") => {
            let notice = extra["notice"].as_str().unwrap_or("interrupted");
            if notice == "failed" {
                let message = blocks
                    .first()
                    .and_then(|b| b["text"].as_str())
                    .unwrap_or("")
                    .to_string();
                json!({ "kind": "notice", "notice": "failed", "message": message })
            } else {
                json!({ "kind": "notice", "notice": "interrupted" })
            }
        }
        _ => json!({ "kind": "provider", "role": role, "extra": extra }),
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
        let mut snap: Option<Value> = None;
        let mut by_idx: BTreeMap<usize, Value> = BTreeMap::new();
        loop {
            let text = frames.next().await?.ok()?;
            let outer: Value = serde_json::from_str(&text).ok()?;
            let frame: Value = serde_json::from_str(outer["value"].as_str()?).ok()?;
            match frame["type"].as_str() {
                Some("snapshot") => {
                    let data = frame["data"].clone();
                    if let Some(arr) = data["records"].as_array() {
                        for pair in arr {
                            if let (Some(idx), Some(rec)) = (pair[0].as_u64(), pair.get(1).cloned())
                            {
                                by_idx.insert(idx as usize, rec);
                            }
                        }
                    }
                    snap = Some(data);
                }
                Some("page") => {
                    if let Some(arr) = frame["records"].as_array() {
                        for pair in arr {
                            if let (Some(idx), Some(rec)) = (pair[0].as_u64(), pair.get(1).cloned())
                            {
                                by_idx.insert(idx as usize, rec);
                            }
                        }
                    }
                }
                Some("ready") => break,
                _ => {}
            }
        }
        let mut data = snap?;
        let total = data["row_count"].as_u64().unwrap_or(0) as usize;
        while by_idx.len() < total {
            let missing = (0..total).find(|i| !by_idx.contains_key(i))?;
            let fetch = serde_json::json!({
                "type": "fetch",
                "start": missing,
                "limit": 100,
            })
            .to_string();
            let req = serde_json::json!({
                "channel": "agent-events",
                "source": uid,
                "value": fetch,
            });
            outbound.send(req.to_string()).await.ok()?;
            let text = frames.next().await?.ok()?;
            let outer: Value = serde_json::from_str(&text).ok()?;
            let frame: Value = serde_json::from_str(outer["value"].as_str()?).ok()?;
            if frame["type"].as_str() == Some("page")
                && let Some(arr) = frame["records"].as_array()
            {
                let before = by_idx.len();
                for pair in arr {
                    if let (Some(idx), Some(rec)) = (pair[0].as_u64(), pair.get(1).cloned()) {
                        by_idx.insert(idx as usize, rec);
                    }
                }
                if by_idx.len() == before {
                    break;
                }
            }
        }
        data["records"] = Value::Array(by_idx.into_values().collect());
        Some(data)
    })
    .await
    .ok()?
}

/// The SQLite document the daemon last wrote: what a stopped daemon leaves behind.
fn snapshot_doc(home: &Path, agent_id: &str) -> Value {
    let path = RidePaths::new(home.to_path_buf())
        .module_sandbox("ride-std", "ride-std-persist-server")
        .join("agents")
        .join(agent_id)
        .join("conversation/conversation.db");
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return json!({});
    };
    let read_meta = |key: &str| -> Value {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null)
    };
    let state = read_meta("state");
    let inbox = read_meta("inbox");
    let mut records = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT payload FROM records ORDER BY idx ASC")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
    {
        for raw in rows.flatten() {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                records.push(val);
            }
        }
    }
    json!({
        "state": state,
        "inbox": inbox,
        "records": records,
    })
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
