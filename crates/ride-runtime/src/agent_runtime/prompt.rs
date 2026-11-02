//! What a history row holds, and who sent it.
//!
//! A [`Prompt`] is what the provider is sent, where a compaction cut the
//! history, a control the host sent, or a notice the agent never reads. Who
//! sent a prompt is kept on its row beside it, as the agent's entry carries
//! it; the model reads it as a line before the prompt. A row and an entry turn
//! into each other. System prompts are worked out, not kept.

use crate::ask::AskUserInput;
use crate::store::model;
use chrono::{DateTime, SecondsFormat, Utc};
use ride_agent::{Body, Entry};
use ride_ai::{ContentBlock, ImageSource, Role};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

pub use ride_agent::{Compaction, Control, ControlAction, Notice};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    /// A prompt as the provider is sent it.
    Provider(ride_ai::Prompt),
    Compaction(Compaction),
    Control(Control),
    Notice(Notice),
}

impl From<Body> for Prompt {
    fn from(body: Body) -> Self {
        match body {
            Body::Provider(prompt) => Prompt::Provider(prompt),
            Body::Compaction(compaction) => Prompt::Compaction(compaction),
            Body::Control(control) => Prompt::Control(control),
            Body::Notice(notice) => Prompt::Notice(notice),
        }
    }
}

impl From<Prompt> for Body {
    fn from(prompt: Prompt) -> Self {
        match prompt {
            Prompt::Provider(prompt) => Body::Provider(prompt),
            Prompt::Compaction(compaction) => Body::Compaction(compaction),
            Prompt::Control(control) => Body::Control(control),
            Prompt::Notice(notice) => Body::Notice(notice),
        }
    }
}

/// The cue a Story's Start control sends the narrator.
const STORY_START: &str = "[Story control: start]\n\
现在开始故事。先建立开场场景与处境，然后给玩家第一批选择。这是界面指令，不是主角说的话。";

/// The cue a Story's Continue control sends the narrator.
const STORY_CONTINUE: &str = "[Story control: continue]\n\
从故事停下的地方继续，然后给玩家接下来的选择。这是界面指令，不是主角说的话。";

/// The control a Story's Start/Continue button sends: clients render the
/// action, while the narrator reads the cue as a user prompt.
pub fn narrator_control(action: ControlAction) -> Control {
    let text = match action {
        ControlAction::StoryStart => STORY_START,
        // A resolved advance is never Continue alone: it arrived as one of
        // the two above, or as an advance the runtime already settled.
        ControlAction::StoryContinue | ControlAction::StoryAdvance => STORY_CONTINUE,
        ControlAction::ScriptUpdated => SCRIPT_UPDATED,
    };
    Control {
        action,
        content: vec![ContentBlock::Text { text: text.into() }],
    }
}

/// A legacy script-update cue kept for records written before scripts became
/// immutable.
const SCRIPT_UPDATED: &str = "[Script update]\n\
本次游玩开始后剧本已经固定。继续之前先用 `instructions` 读一遍。";

/// How far an answer or a summary got, as its row keeps it; every other row
/// is done. The agent's [`ride_agent::State`], in a column.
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

impl From<ride_agent::State> for State {
    fn from(state: ride_agent::State) -> Self {
        match state {
            ride_agent::State::Done => State::Done,
            ride_agent::State::Writing => State::Writing,
            ride_agent::State::Cut => State::Cut,
        }
    }
}

impl From<State> for ride_agent::State {
    fn from(state: State) -> Self {
        match state {
            State::Done => ride_agent::State::Done,
            State::Writing => ride_agent::State::Writing,
            State::Cut => ride_agent::State::Cut,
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
    /// A person at the client that declared this `connect_id`.
    Client { connect_id: String },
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

/// A person's message as the blocks an agent reads: its words, then each
/// image as base64.
pub fn prompt_blocks(text: &str, images: &[(String, String)]) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    let text = text.trim();
    if !text.is_empty() {
        blocks.push(ContentBlock::Text {
            text: text.to_string(),
        });
    }
    for (media_type, data) in images {
        blocks.push(ContentBlock::Image {
            source: ImageSource::Base64 {
                media_type: media_type.clone(),
                data: data.clone(),
            },
        });
    }
    blocks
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
pub(crate) fn render(entry: &Entry<SenderInfo>) -> Option<ride_ai::Prompt> {
    match (&entry.body, &entry.meta) {
        (Body::Provider(prompt), Some(sender)) => Some(ride_ai::Prompt::new(
            prompt.role,
            read(Some(sender), &prompt.content),
        )),
        _ => ride_agent::render(entry),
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
    let send_time = sender.sent_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let info = match &sender.from {
        Sender::Client { connect_id } => json!({
            "send_from": format!("user:{connect_id}"),
            "send_time": send_time,
            "connect_id": connect_id,
        }),
        Sender::Agent { name } => json!({
            "send_from": format!("agent:{name}"),
            "send_time": send_time,
        }),
        Sender::Report { name } => {
            json!({
                "send_from": format!("agent:{name}"),
                "send_time": send_time,
                "report": true,
            })
        }
        Sender::Anonymous => json!({
            "send_from": "unknown",
            "send_time": send_time,
        }),
        Sender::Channel {
            channel,
            conversation,
            from,
            display,
            tips,
        } => {
            let mut info = json!({
                "send_from": format!("{channel}:{}", display.as_deref().unwrap_or(from.as_str())),
                "send_time": send_time,
                "channel": channel,
                "conversation": conversation,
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

/// A question a history leaves waiting for the user, and the call it answers.
pub(crate) struct Waiting {
    pub tool_use_id: String,
    pub questions: Vec<crate::ask::AskQuestion>,
}

/// The question `history` leaves waiting: an `ask_user` call, written whole,
/// as the last call of the last prompt, its run cut off by its process.
pub(crate) fn waiting(history: &[Entry<SenderInfo>]) -> Option<Waiting> {
    let last = history
        .iter()
        .rev()
        .find(|entry| ride_agent::render(entry).is_some())?;
    if last.state != ride_agent::State::Done {
        return None;
    }
    let Body::Provider(prompt) = &last.body else {
        return None;
    };
    if prompt.role != Role::Assistant {
        return None;
    }
    let call = (prompt.content.iter().rev()).find_map(|block| match block {
        ContentBlock::ToolCall(call) => Some(call),
        _ => None,
    })?;
    if call.name != "ask_user" {
        return None;
    }
    let input: AskUserInput = serde_json::from_value(call.input.clone()).ok()?;
    Some(Waiting {
        tool_use_id: call.id.clone(),
        questions: input.questions,
    })
}

/// Whether `record` replaces everything before it: a summary written whole.
pub(crate) fn compacts(record: &model::prompts::Model) -> bool {
    matches!(record.prompt, Prompt::Compaction(_)) && record.state == State::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_ai::Role;

    fn text(text: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text { text: text.into() }]
    }

    fn record(sender: Option<SenderInfo>, prompt: Prompt) -> model::prompts::Model {
        model::prompts::Model {
            id: Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            sender,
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

    fn provider(role: Role, content: Vec<ContentBlock>) -> Prompt {
        Prompt::Provider(ride_ai::Prompt { role, content })
    }

    #[test]
    fn the_agent_goes_on_from_the_last_compaction_and_reads_no_notice() {
        let chain = [
            record(None, provider(Role::User, text("old"))),
            record(
                None,
                Prompt::Compaction(Compaction {
                    content: text("summary"),
                }),
            ),
            record(None, Prompt::Notice(Notice::Interrupted)),
            record(None, provider(Role::Assistant, text("hi"))),
        ];
        let entries = entries(&chain);
        assert_eq!(entries.len(), 3);
        let read: Vec<_> = (entries.iter().filter_map(render))
            .map(|p| (p.role, p.content))
            .collect();
        assert_eq!(
            read,
            vec![(Role::User, text("summary")), (Role::Assistant, text("hi")),]
        );
    }

    #[test]
    fn a_prompt_is_read_after_its_sender_line() {
        let sender = SenderInfo::now(Sender::Agent {
            name: "alice".into(),
        });
        let record = record(Some(sender.clone()), provider(Role::User, text("hello")));
        let read = render(&entry(&record)).unwrap();
        assert_eq!(
            read.content[0],
            ContentBlock::Text {
                text: sender_line(&sender)
            }
        );
        assert_eq!(read.content[1..], text("hello"));
    }

    #[test]
    fn a_record_and_its_entry_turn_into_each_other() {
        let sender = SenderInfo::now(Sender::Anonymous);
        let mut kept = record(Some(sender), provider(Role::User, text("hello")));
        kept.parent_id = Some(Uuid::now_v7());
        assert_eq!(super::record(&entry(&kept), kept.parent_id), kept);
    }

    #[test]
    fn a_client_is_named_by_its_connect_id() {
        let line = sender_line(&SenderInfo::now(Sender::Client {
            connect_id: "c1".into(),
        }));
        assert!(line.starts_with("#[info("), "{line}");
        assert!(line.contains(r#""send_from":"user:c1""#), "{line}");
        assert!(line.contains(r#""connect_id":"c1""#), "{line}");
    }

    #[test]
    fn an_agent_and_anonymous_caller_format_their_send_from() {
        let line = sender_line(&SenderInfo::now(Sender::Anonymous));
        assert!(line.contains(r#""send_from":"unknown""#), "{line}");
        let line = sender_line(&SenderInfo::now(Sender::Agent {
            name: "alice".into(),
        }));
        assert!(line.contains(r#""send_from":"agent:alice""#), "{line}");
    }
}
