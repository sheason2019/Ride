//! Conversation documents as a test reads them: the daemon's live Loro
//! document over its own WebSocket, falling back to the snapshot it keeps
//! when no daemon is listening.

use std::path::Path;
use std::time::Duration;

use base64::Engine;
use futures::StreamExt;
use ride_kernel::socket::ClientSocket;
use ride_kernel::{ClientCredential, RidePaths};
use serde_json::{Value, json};

/// The whole conversation of `agent_id`, as its document holds it.
pub async fn conversation_doc(home: &Path, url: &str, agent_id: &str) -> Value {
    let doc = live_doc(home, url, agent_id)
        .await
        .unwrap_or_else(|| snapshot_doc(home, agent_id));
    let entries: Vec<Value> = Value::from(doc.get_list("prompts").get_deep_value())
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut entry| {
            // Who sent a message: the `source` in its prompt's extra, lifted
            // here so a test can name the agent a report came from.
            entry["source"] = entry["prompt"]["extra"]["source"].clone();
            entry
        })
        .collect();
    let inbox: Vec<Value> = Value::from(doc.get_list("inbox").get_deep_value())
        .as_array()
        .cloned()
        .unwrap_or_default();
    let state = Value::from(doc.get_map("state").get_deep_value());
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
        .map(|entry| json!({ "text": blocks_text(&entry["blocks"]) }))
        .collect();
    json!({
        "state": state["run"],
        "entries": entries,
        "inbox_entries": inbox_entries,
        "inbox_lines": inbox_lines,
    })
}

/// The live document, when a daemon answers: the opening sends it whole in
/// updates that end with `ready`.
async fn live_doc(home: &Path, url: &str, agent_id: &str) -> Option<loro::LoroDoc> {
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
    let doc = loro::LoroDoc::new();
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
        loop {
            let text = frames.next().await?.ok()?;
            let outer: Value = serde_json::from_str(&text).ok()?;
            let frame: Value = serde_json::from_str(outer["value"].as_str()?).ok()?;
            match frame["type"].as_str() {
                Some("update") => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(frame["update"].as_str()?)
                        .ok()?;
                    doc.import(&bytes).ok()?;
                }
                Some("ready") => return Some(()),
                _ => {}
            }
        }
    })
    .await
    .ok()??;
    Some(doc)
}

/// The snapshot the daemon last wrote: what a stopped daemon leaves behind.
fn snapshot_doc(home: &Path, agent_id: &str) -> loro::LoroDoc {
    let path = RidePaths::new(home.to_path_buf())
        .bundle_sandbox("ride-std")
        .join("agents")
        .join(agent_id)
        .join("conversation/snapshot.loro");
    let doc = loro::LoroDoc::new();
    if let Ok(bytes) = std::fs::read(path) {
        let _ = doc.import(&bytes);
    }
    doc
}

/// The words a list of Loro content blocks carries.
pub fn blocks_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
