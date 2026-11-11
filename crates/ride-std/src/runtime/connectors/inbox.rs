//! The inbox driver: connects an external JSON-RPC stdio source via the host's
//! `"sys.stdio"` capability and delivers inbound prompts to subscribed agents.

use crate::ai::ContentBlock;
use crate::rt::WireStdioRequest;
use crate::runtime::agent_runtime::{InboxItem, Sender, SenderInfo};
use crate::runtime::config::SourceConfig;
use crate::runtime::ride::Ride;
use futures::StreamExt;
use futures::future::BoxFuture;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Weak;

const DEDUP: usize = 2048;

pub(super) async fn start(
    root: &Path,
    name: String,
    source: &SourceConfig,
    ride: Weak<Ride>,
) -> Result<BoxFuture<'static, ()>, String> {
    let mut lines = crate::rt::stdio_stream(WireStdioRequest {
        name: name.clone(),
        command: source.command.clone(),
        args: source.args.clone(),
        env: source.env.clone(),
        cwd: crate::host_fs::bundle_host_path(root),
    })
    .await?;

    let subscribers = source.subscribers.clone();
    let tips = source.tips.clone();
    Ok(Box::pin(async move {
        let mut dedup: VecDeque<String> = VecDeque::new();
        while let Some(Ok(frame)) = lines.next().await {
            let Ok(text) = String::from_utf8(frame.body) else {
                continue;
            };
            let Ok(message): Result<Value, _> = serde_json::from_str(&text) else {
                eprintln!("source `{name}`: unreadable line: {text}");
                continue;
            };
            if message.get("method").and_then(Value::as_str) == Some("inbox/submit") {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let _ = deliver(
                    &name,
                    &subscribers,
                    tips.as_deref(),
                    &ride,
                    &mut dedup,
                    params,
                )
                .await;
            }
        }
    }))
}

async fn deliver(
    name: &str,
    subscribers: &[String],
    tips: Option<&str>,
    ride: &Weak<Ride>,
    dedup: &mut VecDeque<String>,
    params: Value,
) -> bool {
    if let Some(key) = params.get("dedup").and_then(Value::as_str) {
        if dedup.iter().any(|seen| seen == key) {
            return true;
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
        return false;
    }
    let Some(ride) = ride.upgrade() else {
        return false;
    };
    let who = params.get("sender").cloned().unwrap_or(Value::Null);
    let conversation = who
        .get("conversation")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let from = who
        .get("from")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let display = who
        .get("display")
        .and_then(Value::as_str)
        .map(str::to_string);
    let sender = SenderInfo::now(Sender::Channel {
        channel: name.to_string(),
        conversation,
        from,
        display,
        tips: tips.map(str::to_string),
    });
    let mut accepted = false;
    for subscriber in subscribers {
        if let Ok(agent) = ride.agent(subscriber).await
            && agent
                .send(InboxItem::Prompt(content.clone()), Some(sender.clone()))
                .await
                .is_ok()
        {
            accepted = true;
        }
    }
    accepted
}
