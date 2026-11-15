//! What a history row holds, and who sent it.
//!
//! A [`Prompt`] is what the provider is sent, where a compaction cut the
//! history, or a notice the agent never reads. Who sent a prompt is kept on
//! its row beside it, as the agent's entry carries it; the model reads it as a
//! line before the prompt. A row and an entry turn into each other. System
//! prompts are worked out, not kept.

use crate::ai::ContentBlock;
use crate::workspace::engine::{Body, Entry};
use crate::workspace::store::model;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

pub use crate::workspace::engine::{Compaction, Notice};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    /// A prompt as the provider is sent it.
    Provider(crate::ai::Prompt),
    Compaction(Compaction),
    Notice(Notice),
}

impl From<Body> for Prompt {
    fn from(body: Body) -> Self {
        match body {
            Body::Provider(prompt) => Prompt::Provider(prompt),
            Body::Compaction(compaction) => Prompt::Compaction(compaction),
            Body::Notice(notice) => Prompt::Notice(notice),
        }
    }
}

impl From<Prompt> for Body {
    fn from(prompt: Prompt) -> Self {
        match prompt {
            Prompt::Provider(prompt) => Body::Provider(prompt),
            Prompt::Compaction(compaction) => Body::Compaction(compaction),
            Prompt::Notice(notice) => Body::Notice(notice),
        }
    }
}

/// How far an answer or a summary got, as its row keeps it; every other row
/// is done. The agent's [`crate::workspace::engine::State`], in a column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    /// Still being written: its content is the document's `draft` until the
    /// record is settled whole.
    Writing,
    /// Stopped before it was written whole. A summary cut short replaces
    /// nothing.
    Cut,
}

impl From<crate::workspace::engine::State> for State {
    fn from(state: crate::workspace::engine::State) -> Self {
        match state {
            crate::workspace::engine::State::Done => State::Done,
            crate::workspace::engine::State::Writing => State::Writing,
            crate::workspace::engine::State::Cut => State::Cut,
        }
    }
}

impl From<State> for crate::workspace::engine::State {
    fn from(state: State) -> Self {
        match state {
            State::Done => crate::workspace::engine::State::Done,
            State::Writing => crate::workspace::engine::State::Writing,
            State::Cut => crate::workspace::engine::State::Cut,
        }
    }
}

/// Who a prompt is from, and when it was sent. The door a prompt comes in by
/// decides it; how the model reads it is [`sender_line`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SenderInfo {
    pub from: Sender,
    pub sent_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Sender {
    /// A person at the client that declared this `connect_id`, on the
    /// machine the URL names: where the sender sits, as a call reaches it.
    Client { connect_id: String, machine: String },
    /// Another agent, by name.
    Agent { name: String },
    /// A sub-agent's report on the task it was given: its name and what it
    /// has to say.
    Report { name: String },
    /// A caller that declared no `connect_id`.
    Anonymous,
    /// A message that came in over an external source's channel: the channel
    /// it arrived by, the conversation to reply into, who sent it, and the
    /// source's tips on how to reply.
    Channel {
        channel: String,
        conversation: String,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tips: Option<String>,
    },
}

impl SenderInfo {
    /// A prompt from `from`, sent now.
    pub fn now(from: Sender) -> Self {
        Self {
            from,
            sent_at: Utc::now(),
        }
    }
}

/// What the model reads of `entry`: a prompt after its sender's line.
pub(crate) fn render(entry: &Entry<SenderInfo>) -> Option<crate::ai::Prompt> {
    match (&entry.body, &entry.meta) {
        (Body::Provider(prompt), Some(sender)) => Some(crate::ai::Prompt::new(
            prompt.role,
            read(Some(sender), &prompt.content),
        )),
        _ => crate::workspace::engine::render(entry),
    }
}

/// The entry `record` keeps.
pub(crate) fn entry(record: &model::prompts::Model) -> Entry<SenderInfo> {
    Entry {
        id: record.id,
        at: record.created_at,
        body: record.prompt.clone().into(),
        meta: record.sender.clone(),
        usage: record.usage(),
        state: record.state.into(),
        thinking_started_at: record.thinking_started_at,
        thinking_ended_at: record.thinking_ended_at,
    }
}

/// The record that keeps `entry`, after the record `after`.
pub(crate) fn record(entry: &Entry<SenderInfo>, after: Option<Uuid>) -> model::prompts::Model {
    let usage = entry.usage.unwrap_or_default();
    model::prompts::Model {
        id: entry.id,
        parent_id: after,
        created_at: entry.at,
        sender: entry.meta.clone(),
        prompt: entry.body.clone().into(),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        state: entry.state.into(),
        thinking_started_at: entry.thinking_started_at,
        thinking_ended_at: entry.thinking_ended_at,
    }
}

/// The line a message is read after: who sent it, and when.
fn sender_line(sender: &SenderInfo) -> String {
    let time = sender.sent_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let info = match &sender.from {
        Sender::Client {
            connect_id: _,
            machine,
        } => json!({
            "source": "user",
            "machine": machine,
            "time": time,
        }),
        Sender::Agent { name } => json!({
            "source": format!("agent:{name}"),
            "time": time,
        }),
        Sender::Report { name } => json!({
            "source": format!("agent:{name}"),
            "time": time,
        }),
        Sender::Anonymous => json!({
            "source": "unknown",
            "time": time,
        }),
        Sender::Channel {
            channel,
            conversation,
            from,
            display,
            tips,
        } => {
            let mut info = json!({
                "source": format!("{channel}:{}", display.as_deref().unwrap_or(from.as_str())),
                "time": time,
                "extra": { "conversation": conversation },
            });
            if let Some(tips) = tips {
                info["tips"] = serde_json::Value::String(tips.clone());
            }
            info
        }
    };
    format!("#[info({info})]")
}

/// A prompt as the model reads it: its sender's line, then the prompt.
fn read(sender: Option<&SenderInfo>, content: &[ContentBlock]) -> Vec<ContentBlock> {
    let line = sender.map(|sender| ContentBlock::Text {
        text: sender_line(sender),
    });
    line.into_iter().chain(content.iter().cloned()).collect()
}

/// The history an agent goes on from: the chain from its last compaction on.
pub(crate) fn entries(chain: &[model::prompts::Model]) -> Vec<Entry<SenderInfo>> {
    let start = chain.iter().rposition(compacts).unwrap_or(0);
    chain[start..].iter().map(entry).collect()
}

/// Whether `record` replaces everything before it: a summary written whole.
pub(crate) fn compacts(record: &model::prompts::Model) -> bool {
    matches!(record.prompt, Prompt::Compaction(_)) && record.state == State::Done
}
