//! The inbox driver: runs an external JSON-RPC source as a host process via
//! `process.spawn`, handshakes on its stdin stream, delivers inbound prompts to
//! subscribed agents, and writes their answers back on the same stdin stream.

use crate::ride::kernel::process;
use crate::workspace::config::SourceConfig;
use crate::workspace::conversation::{
    Conversation, Ending, InboxItem, Prompt, State, wait_for_item,
};
use crate::workspace::ride::Ride;
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use ride_std_core::types::{ContentBlock, Role};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Weak;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

const DEDUP: usize = 2048;
const REPLY_BUFFER: usize = 64;

pub(super) async fn start(
    root: &Path,
    name: String,
    source: &SourceConfig,
    ride: Weak<Ride>,
) -> Result<BoxFuture<'static, ()>, String> {
    let (mut writer, reader) = crate::wit_stream::new::<String>();
    let (replies, mut inbox) = mpsc::channel::<String>(REPLY_BUFFER);
    crate::platform::rt::spawn(async move {
        while let Some(line) = inbox.recv().await {
            if writer.write_one(line).await.is_some() {
                break;
            }
        }
        drop(writer);
    });
    let events = crate::platform::rt::spawn_process(
        process::SpawnRequest {
            command: source.command.clone(),
            args: source.args.clone(),
            env: source.env.clone().into_iter().collect(),
            cwd: Some(
                crate::platform::fs::bundle_host_path(root)
                    .display()
                    .to_string(),
            ),
        },
        Some(reader),
    )
    .await?;
    let mut events = line_framed(events);
    let init = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocol": 1, "name": name }
    });
    replies
        .send(init.to_string())
        .await
        .map_err(|_| format!("source `{name}`: stdin closed before initialize"))?;
    let first = crate::platform::rt::timeout(Duration::from_secs(10), async {
        while let Some(event) = events.next().await {
            match event {
                process::ProcessEvent::Stdout(line) => return Some(line),
                process::ProcessEvent::Stderr(line) => eprintln!("source `{name}`: {line}"),
                _ => return None,
            }
        }
        None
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
    Ok(Box::pin(async move {
        let mut dedup: VecDeque<String> = VecDeque::new();
        while let Some(event) = events.next().await {
            let text = match event {
                process::ProcessEvent::Stdout(text) => text,
                process::ProcessEvent::Stderr(line) => {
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
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                deliver(
                    &name,
                    &subscribers,
                    tips.as_deref(),
                    &ride,
                    &mut dedup,
                    params,
                    &replies,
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
    replies: &mpsc::Sender<String>,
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
    let Some(ride) = ride.upgrade() else {
        return;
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
    // Channel identity and context travel as flat extra keys. The machine
    // module on the ingest chain fills in `time` and a missing `source`.
    let who_label = display.as_deref().unwrap_or(from.as_str());
    let mut extra = ride_std_core::types::Extra::new();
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
        let Ok(agent) = ride.agent(subscriber).await else {
            continue;
        };
        let Ok(updates) = agent.watch().await else {
            continue;
        };
        // Untrusted channel input goes through the same onion slice as every
        // other inbox delivery, so a policy can refuse or rewrite it.
        let Ok(Some((content, extra))) = crate::onion::ingest_prompt(
            subscriber,
            Uuid::new_v4().to_string(),
            content.clone(),
            extra.clone(),
        )
        .await
        else {
            continue;
        };
        let Ok(item) = agent.send(InboxItem::Prompt(content), extra).await else {
            continue;
        };
        let (agent, replies, conversation, from) = (
            agent.clone(),
            replies.downgrade(),
            conversation.clone(),
            from.clone(),
        );
        crate::platform::rt::spawn(async move {
            // Only a turn that came to rest has an answer to relay: a cut
            // one, or a watch that lost the agent, has none.
            if !matches!(wait_for_item(updates, &item).await, Ok(Ending::Idle)) {
                return;
            }
            // A weak sender: once the source is gone, no long answer keeps
            // its writer and the host pipe alive.
            let Some(replies) = replies.upgrade() else {
                return;
            };
            let Some(text) = last_answer(agent.history()) else {
                return;
            };
            let reply = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "inbox/reply",
                "params": {
                    "item": item,
                    "conversation": conversation,
                    "from": from,
                    "content": [{ "type": "text", "text": text }],
                }
            });
            let _ = replies.send(reply.to_string()).await;
        });
    }
}

/// A line longer than this is dropped as malformed: a runaway source must not
/// grow the buffer without bound.
const MAX_LINE: usize = 16 * 1024 * 1024;

/// Reassembles the host's raw output chunks into whole lines: the JSON-RPC
/// source speaks one message per line, and that framing is this driver's
/// policy, not the host's.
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

/// Frames a raw process-event stream into lines on stdout, passing the other
/// events through untouched.
fn line_framed(
    mut events: BoxStream<'static, process::ProcessEvent>,
) -> BoxStream<'static, process::ProcessEvent> {
    Box::pin(async_stream::stream! {
        let mut buffer = LineBuffer::default();
        while let Some(event) = events.next().await {
            match event {
                process::ProcessEvent::Stdout(chunk) => {
                    for line in buffer.push(&chunk) {
                        yield process::ProcessEvent::Stdout(line);
                    }
                }
                other => yield other,
            }
        }
        if let Some(line) = buffer.finish() {
            yield process::ProcessEvent::Stdout(line);
        }
    })
}

/// The answer this turn settled on, read from the conversation's end one
/// record at a time: the walk stops at the turn's own prompt or a
/// compaction, so an earlier turn's answer is never sent again, and only a
/// settled record counts.
fn last_answer(conversation: &Conversation) -> Option<String> {
    let mut at = conversation.row_count();
    while at > 0 {
        at -= 1;
        let record = conversation.record_at(at)?;
        match &record.prompt {
            Prompt::Provider(prompt) if prompt.role == Role::Assistant => {
                if record.state != State::Done {
                    return None;
                }
                let text = prompt
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return (!text.trim().is_empty()).then_some(text);
            }
            Prompt::Provider(prompt) if prompt.role == Role::User => return None,
            Prompt::Compaction(_) => return None,
            _ => {}
        }
    }
    None
}
