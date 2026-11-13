//! The inbox driver: runs an external JSON-RPC source as a host process via
//! `process.spawn`, handshakes on its stdin stream, delivers inbound prompts to
//! subscribed agents, and writes their answers back on the same stdin stream.

use crate::ai::{ContentBlock, Role};
use crate::ride::kernel::process;
use crate::workspace::config::SourceConfig;
use crate::workspace::conversation::{
    Conversation, InboxItem, Prompt, Sender, SenderInfo, State, wait_for_item,
};
use crate::workspace::ride::Ride;
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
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
    let sender = SenderInfo::now(Sender::Channel {
        channel: name.to_string(),
        conversation: conversation.clone(),
        from: from.clone(),
        display,
        tips: tips.map(str::to_string),
    });
    for subscriber in subscribers {
        let Ok(agent) = ride.agent(subscriber).await else {
            continue;
        };
        let Ok(updates) = agent.watch().await else {
            continue;
        };
        // Untrusted channel input goes through the same onion slice as every
        // other inbox delivery, so a policy can refuse or rewrite it.
        let Ok(ingest) =
            crate::onion::prompt_ingest(crate::ride::std::context::PromptIngestContext {
                state: Vec::new(),
                agent_id: subscriber.clone(),
                entry_id: Uuid::new_v4().to_string(),
                content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
                sender_json: serde_json::to_string(&sender).ok(),
                accepted: true,
            })
            .await
        else {
            continue;
        };
        if !ingest.accepted {
            continue;
        }
        let content: Vec<ContentBlock> =
            serde_json::from_str(&ingest.content_json).unwrap_or_else(|_| content.clone());
        let Ok(item) = agent
            .send(InboxItem::Prompt(content), Some(sender.clone()))
            .await
        else {
            continue;
        };
        let (agent, replies, conversation, from) = (
            agent.clone(),
            replies.downgrade(),
            conversation.clone(),
            from.clone(),
        );
        crate::platform::rt::spawn(async move {
            if wait_for_item(updates, &item).await.is_err() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{Prompt as AiPrompt, ToolCall};
    use crate::workspace::conversation::Compaction;
    use crate::workspace::store::model::prompts;
    use chrono::Utc;

    fn record(prompt: Prompt) -> prompts::Model {
        prompts::Model {
            id: Uuid::new_v4(),
            parent_id: None,
            created_at: Utc::now(),
            sender: None,
            prompt,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn text(role: Role, body: &str) -> prompts::Model {
        record(Prompt::Provider(AiPrompt::new(
            role,
            vec![ContentBlock::Text { text: body.into() }],
        )))
    }

    fn conversation(records: Vec<prompts::Model>) -> Conversation {
        Conversation::from_records(&records).expect("a conversation")
    }

    #[test]
    fn the_last_assistant_text_is_the_answer() {
        let history = conversation(vec![text(Role::User, "hi"), text(Role::Assistant, "hello")]);
        assert_eq!(last_answer(&history).as_deref(), Some("hello"));
    }

    #[test]
    fn no_assistant_text_means_no_reply() {
        let user_only = conversation(vec![text(Role::User, "hi")]);
        assert_eq!(last_answer(&user_only), None);
        let tool_only = conversation(vec![
            text(Role::User, "hi"),
            record(Prompt::Provider(AiPrompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "t".into(),
                    name: "bash".into(),
                    input: Value::Null,
                })],
            ))),
        ]);
        assert_eq!(last_answer(&tool_only), None);
    }

    #[test]
    fn an_earlier_turns_answer_is_not_sent_again() {
        let history = conversation(vec![
            text(Role::User, "old"),
            text(Role::Assistant, "stale"),
            text(Role::User, "new"),
        ]);
        assert_eq!(last_answer(&history), None);
    }

    #[test]
    fn an_unsettled_answer_is_not_sent() {
        let mut answer = text(Role::Assistant, "half");
        answer.state = State::Writing;
        let history = conversation(vec![
            text(Role::User, "hi"),
            text(Role::Assistant, "stale"),
            answer,
        ]);
        assert_eq!(last_answer(&history), None);
    }

    #[test]
    fn a_compaction_ends_the_walk() {
        let history = conversation(vec![
            text(Role::User, "hi"),
            text(Role::Assistant, "stale"),
            record(Prompt::Compaction(Compaction {
                content: Vec::new(),
            })),
        ]);
        assert_eq!(last_answer(&history), None);
    }

    #[test]
    fn tool_rows_between_answers_are_skipped() {
        let history = conversation(vec![
            text(Role::User, "hi"),
            text(Role::Assistant, "earlier"),
            record(Prompt::Provider(AiPrompt::new(
                Role::ToolResult,
                Vec::new(),
            ))),
            text(Role::Assistant, "final"),
        ]);
        assert_eq!(last_answer(&history).as_deref(), Some("final"));
    }

    #[test]
    fn lines_are_split_and_carriage_returns_stripped() {
        let mut buffer = LineBuffer::default();
        assert_eq!(
            buffer.push("a\r\n\r\nb\r\n"),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn a_line_split_across_chunks_is_reassembled() {
        let mut buffer = LineBuffer::default();
        assert!(buffer.push("hel").is_empty());
        assert_eq!(buffer.push("lo\nwor"), vec!["hello".to_string()]);
        assert_eq!(buffer.push("ld\n"), vec!["world".to_string()]);
    }

    #[test]
    fn a_trailing_partial_line_is_finished() {
        let mut buffer = LineBuffer::default();
        assert!(buffer.push("tail").is_empty());
        assert_eq!(buffer.finish().as_deref(), Some("tail"));
    }

    #[test]
    fn an_oversized_line_is_dropped() {
        let mut buffer = LineBuffer::default();
        let giant = "x".repeat(MAX_LINE + 1);
        assert!(buffer.push(&giant).is_empty());
        assert_eq!(buffer.push("ok\n"), vec!["ok".to_string()]);
    }
}
