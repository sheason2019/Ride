//! The Anthropic messages wire format: the request a conversation is sent as,
//! and the events a reply streams back as. Each wire type sits with the
//! conversion that makes or reads it.

use crate::ai::config::{Effort, ModelConfig};
use crate::ai::error::ProviderError;
use crate::ai::protocol::{StreamEvent, ToolCalls};
use crate::ai::types::{
    ContentBlock, FinishReason, ImageSource, Prompt, PromptDelta, Role, Thinking, Tool, ToolCall,
    ToolResult, Usage,
};
use schemars::schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ----- request --------------------------------------------------------------

#[derive(Serialize)]
pub(super) struct Request<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Block<'a>>,
    messages: Vec<Conversation<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig>,
    stream: bool,
}

#[derive(Serialize)]
struct OutputConfig {
    effort: Effort,
}

impl<'a> Request<'a> {
    pub(super) fn new(model: &'a ModelConfig, prompts: &'a [Prompt], tools: &'a [Tool]) -> Self {
        let system = prompts
            .iter()
            .filter(|p| p.role == Role::System)
            .flat_map(|p| &p.content)
            .filter(|b| matches!(b, ContentBlock::Text { .. }))
            .filter_map(Block::from_content)
            .collect();

        // Turns alternate, so adjacent turns of one role merge: tool answers and
        // the user's words after them are one user turn.
        let mut messages: Vec<Conversation> = Vec::with_capacity(prompts.len());
        for message in prompts.iter().filter_map(Message::from_prompt) {
            match messages.last_mut() {
                Some(Conversation::Carried(last)) if last.role == message.role => {
                    last.content.extend(message.content)
                }
                _ => messages.push(Conversation::Carried(message)),
            }
        }
        let messages = mend_broken_calls(messages);

        let mut request = Request {
            model: &model.id,
            max_tokens: model.max_output_tokens,
            system,
            messages,
            tools: tools.iter().map(WireTool::from).collect(),
            output_config: model.effort.map(|effort| OutputConfig { effort }),
            stream: true,
        };
        request.cache_breakpoints();
        request
    }
    /// Prompt caching: a breakpoint on the last system block, on the last tool,
    /// and on the newest block of the conversation.
    fn cache_breakpoints(&mut self) {
        let breakpoints = [
            self.system.last_mut().map(|b| &mut b.cache_control),
            self.tools.last_mut().map(|t| &mut t.cache_control),
            self.messages
                .last_mut()
                .and_then(|m| match m {
                    Conversation::Carried(message) => message.content.last_mut(),
                    Conversation::Note(_) => None,
                })
                .map(|b| &mut b.cache_control),
        ];
        for cache_control in breakpoints.into_iter().flatten() {
            *cache_control = Some(CacheControl::Ephemeral);
        }
    }
}

/// The conversation with its broken calls mended: a tool call whose
/// arguments read as no JSON — a model that wrapped them in a string, or
/// left them half-formed — travels as no call at all. It and the result
/// that answered it become one note, in the model's own words, saying what
/// was sent, that the tool never ran, and to call again: the model meets
/// its own failure and can mend its ways, rather than a call whose
/// arguments were quietly replaced.
fn mend_broken_calls(messages: Vec<Conversation<'_>>) -> Vec<Conversation<'_>> {
    let mut broken = std::collections::HashSet::new();
    for message in &messages {
        if let Conversation::Carried(Message { content, .. }) = message {
            for block in content {
                if let Kind::ToolUse { id, input, .. } = &block.kind
                    && !input.is_object()
                {
                    broken.insert(*id);
                }
            }
        }
    }
    if broken.is_empty() {
        return messages;
    }
    let mut mended = Vec::with_capacity(messages.len());
    for message in messages {
        let Conversation::Carried(Message { role, content }) = message else {
            mended.push(message);
            continue;
        };
        let mut notes = Vec::new();
        let kept: Vec<Block> = content
            .into_iter()
            .filter(|block| match &block.kind {
                Kind::ToolUse { id, name, input } if broken.contains(id) => {
                    notes.push(mend_note(name, input));
                    false
                }
                Kind::ToolResult { tool_use_id, .. } if broken.contains(tool_use_id) => false,
                _ => true,
            })
            .collect();
        if !kept.is_empty() {
            mended.push(Conversation::Carried(Message {
                role,
                content: kept,
            }));
        }
        mended.extend(notes.into_iter().map(Conversation::Note));
    }
    mended
}

/// The note a broken call becomes, in words the model can act on.
fn mend_note(name: &str, input: &Value) -> String {
    let received = match input {
        Value::String(text) => format!(
            "一个 JSON 字符串（{} 字符）：{}",
            text.chars().count(),
            truncate(text, 160)
        ),
        other => format!("一个{}", json_type_name(other)),
    };
    format!(
        "工具调用未执行：你调用 `{name}` 的参数不是合法 JSON object（收到的是{received}）。请用合法 JSON object 重新调用。"
    )
}

/// The JSON value's kind, in the model's own words.
fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "布尔值",
        Value::Number(_) => "数字",
        Value::String(_) => "字符串",
        Value::Array(_) => "数组",
        Value::Object(_) => "对象",
    }
}

/// The start of `text`, cut at a character boundary near `max`.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

#[derive(Serialize)]
struct Message<'a> {
    role: WireRole,
    content: Vec<Block<'a>>,
}

/// A message of the conversation: one the prompts carried, or a note this
/// request writes — what a tool call whose arguments read as no JSON became,
/// so the model meets its own failure as words, not as a call with its
/// arguments quietly replaced.
enum Conversation<'a> {
    Carried(Message<'a>),
    Note(String),
}

impl Serialize for Conversation<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct NoteWire<'a> {
            role: &'a str,
            content: Vec<NoteBlock<'a>>,
        }
        #[derive(Serialize)]
        struct NoteBlock<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
            text: &'a str,
        }
        match self {
            Conversation::Carried(message) => message.serialize(serializer),
            Conversation::Note(text) => NoteWire {
                role: "user",
                content: vec![NoteBlock { kind: "text", text }],
            }
            .serialize(serializer),
        }
    }
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum WireRole {
    User,
    Assistant,
}

impl<'a> Message<'a> {
    /// The turn a prompt is. A system prompt is no turn, and neither is a prompt
    /// with nothing to send, which the API would refuse.
    fn from_prompt(prompt: &'a Prompt) -> Option<Self> {
        let role = match prompt.role {
            Role::System => return None,
            Role::User | Role::ToolResult => WireRole::User,
            Role::Assistant => WireRole::Assistant,
        };
        let content: Vec<Block> = prompt
            .content
            .iter()
            .filter_map(Block::from_content)
            .collect();
        (!content.is_empty()).then_some(Message { role, content })
    }
}

/// A content block, and the cache breakpoint it may carry.
#[derive(Serialize)]
struct Block<'a> {
    #[serde(flatten)]
    kind: Kind<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Kind<'a> {
    Text {
        text: &'a str,
    },
    Image {
        source: Source<'a>,
    },
    Thinking {
        thinking: &'a str,
        signature: &'a str,
    },
    ToolUse {
        id: &'a str,
        name: &'a str,
        input: &'a Value,
    },
    ToolResult {
        tool_use_id: &'a str,
        content: Vec<Block<'a>>,
        is_error: bool,
    },
}

impl<'a> Block<'a> {
    /// The block a content block is sent as. Thinking without a signature is
    /// none: the API takes thinking back only under the signature it issued.
    fn from_content(block: &'a ContentBlock) -> Option<Self> {
        let kind = match block {
            ContentBlock::Text { text } => Kind::Text { text },
            ContentBlock::Image { source } => Kind::Image {
                source: source.into(),
            },
            ContentBlock::Thinking(Thinking { text, signature }) => Kind::Thinking {
                thinking: text,
                signature: signature.as_deref().filter(|s| !s.trim().is_empty())?,
            },
            ContentBlock::ToolCall(ToolCall { id, name, input }) => {
                Kind::ToolUse { id, name, input }
            }
            ContentBlock::ToolResult(ToolResult {
                tool_use_id,
                content,
                is_error,
                ..
            }) => Kind::ToolResult {
                tool_use_id,
                content: content.iter().filter_map(Block::from_content).collect(),
                is_error: *is_error,
            },
        };
        Some(Block {
            kind,
            cache_control: None,
        })
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Source<'a> {
    Base64 { media_type: &'a str, data: &'a str },
    Url { url: &'a str },
}

impl<'a> From<&'a ImageSource> for Source<'a> {
    fn from(source: &'a ImageSource) -> Self {
        match source {
            ImageSource::Url { url } => Source::Url { url },
            ImageSource::Base64 { media_type, data } => Source::Base64 { media_type, data },
        }
    }
}

#[derive(Serialize)]
struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a Schema,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

impl<'a> From<&'a Tool> for WireTool<'a> {
    fn from(tool: &'a Tool) -> Self {
        WireTool {
            name: tool.name.as_ref(),
            description: tool.description.as_ref(),
            input_schema: &tool.input_schema,
            cache_control: None,
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CacheControl {
    Ephemeral,
}

// ----- reply ----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Event {
    MessageStart {
        message: StartedMessage,
    },
    ContentBlockStart {
        index: u32,
        content_block: BlockStart,
    },
    ContentBlockDelta {
        index: u32,
        delta: BlockDelta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: MessageDelta,
        usage: Option<WireUsage>,
    },
    Error {
        error: ApiError,
    },
    #[serde(other)]
    Other,
}

impl StreamEvent for Event {
    fn deltas(self, calls: &mut ToolCalls) -> Result<Vec<PromptDelta>, ProviderError> {
        Ok(match self {
            Event::MessageStart { message } => vec![PromptDelta::Usage(message.usage.into())],
            Event::ContentBlockStart {
                index,
                content_block: BlockStart::ToolUse { id, name },
            } => vec![calls.start(index, id, name)],
            Event::ContentBlockDelta {
                delta: BlockDelta::TextDelta { text },
                ..
            } => vec![PromptDelta::Text(text)],
            Event::ContentBlockDelta {
                delta: BlockDelta::ThinkingDelta { thinking },
                ..
            } => vec![PromptDelta::Thinking(Thinking {
                text: thinking,
                signature: None,
            })],
            Event::ContentBlockDelta {
                delta: BlockDelta::SignatureDelta { signature },
                ..
            } => vec![PromptDelta::Thinking(Thinking {
                text: String::new(),
                signature: Some(signature),
            })],
            Event::ContentBlockDelta {
                index,
                delta: BlockDelta::InputJsonDelta { partial_json },
            } => calls.push(index, partial_json).into_iter().collect(),
            Event::ContentBlockStop { index } => calls.stop(index).into_iter().collect(),
            Event::MessageDelta { delta, usage } => usage
                .map(|usage| PromptDelta::Usage(usage.into()))
                .into_iter()
                .chain(delta.stop_reason.map(|r| PromptDelta::Finish(r.into())))
                .collect(),
            Event::Error { error } => return Err(error.into()),
            Event::ContentBlockStart { .. } | Event::ContentBlockDelta { .. } | Event::Other => {
                vec![]
            }
        })
    }
}

#[derive(Deserialize)]
pub(super) struct StartedMessage {
    #[serde(default)]
    usage: WireUsage,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum BlockStart {
    ToolUse {
        id: String,
        name: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum BlockDelta {
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        thinking: String,
    },
    /// Closes a thinking block: the API takes the thinking back only under it.
    SignatureDelta {
        signature: String,
    },
    InputJsonDelta {
        partial_json: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct MessageDelta {
    stop_reason: Option<StopReason>,
}

#[derive(Deserialize)]
#[serde(transparent)]
struct StopReason(String);

impl From<StopReason> for FinishReason {
    fn from(StopReason(reason): StopReason) -> Self {
        match reason.as_str() {
            "end_turn" | "stop_sequence" => FinishReason::Stop,
            "tool_use" => FinishReason::ToolCalls,
            "max_tokens" => FinishReason::Length,
            other => FinishReason::Other(other.into()),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ApiError {
    #[serde(rename = "type")]
    kind: String,
    message: String,
}

impl From<ApiError> for ProviderError {
    fn from(ApiError { kind, message }: ApiError) -> Self {
        ProviderError::Api { kind, message }
    }
}

#[derive(Deserialize, Default)]
pub(super) struct WireUsage {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    cache_read_input_tokens: Option<u32>,
    cache_creation_input_tokens: Option<u32>,
}

impl From<WireUsage> for Usage {
    fn from(usage: WireUsage) -> Self {
        Usage {
            input_tokens: Usage::counted(usage.input_tokens),
            output_tokens: Usage::counted(usage.output_tokens),
            cache_read_tokens: usage.cache_read_input_tokens,
            cache_write_tokens: usage.cache_creation_input_tokens,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::ToolCallStart;
    use serde_json::json;

    fn body(prompts: &[Prompt], tools: &[Tool]) -> Value {
        let model = ModelConfig {
            id: "claude-3".into(),
            max_output_tokens: 1000,
            effort: None,
        };
        serde_json::to_value(Request::new(&model, prompts, tools)).unwrap()
    }

    fn deltas(calls: &mut ToolCalls, data: &str) -> Vec<PromptDelta> {
        serde_json::from_str::<Event>(data)
            .unwrap()
            .deltas(calls)
            .unwrap()
    }

    fn plain(text: &str) -> ContentBlock {
        ContentBlock::Text { text: text.into() }
    }

    fn answer(text: &str) -> ContentBlock {
        ContentBlock::ToolResult(ToolResult {
            tool_use_id: "toolu_1".into(),
            name: "bash".into(),
            content: vec![plain(text)],
            is_error: false,
            ..Default::default()
        })
    }

    #[test]
    fn a_count_left_out_is_none_not_zero() {
        let mut calls = ToolCalls::default();
        let started = r#"{"type":"message_start","message":{"usage":{"input_tokens":12,"cache_read_input_tokens":0,"output_tokens":1}}}"#;
        assert_eq!(
            deltas(&mut calls, started),
            vec![PromptDelta::Usage(Usage {
                input_tokens: Some(12),
                output_tokens: Some(1),
                cache_read_tokens: Some(0),
                cache_write_tokens: None,
            })]
        );
        let delta = r#"{"type":"message_delta","delta":{},"usage":{"output_tokens":30}}"#;
        assert_eq!(
            deltas(&mut calls, delta),
            vec![PromptDelta::Usage(Usage {
                output_tokens: Some(30),
                ..Usage::default()
            })]
        );
    }

    #[test]
    fn effort_rides_as_output_config() {
        let mut model = ModelConfig {
            id: "glm-5.3".into(),
            max_output_tokens: 1000,
            effort: Some(Effort::Low),
        };
        let body = serde_json::to_value(Request::new(&model, &[], &[])).unwrap();
        assert_eq!(body["output_config"]["effort"], "low");

        model.effort = None;
        let body = serde_json::to_value(Request::new(&model, &[], &[])).unwrap();
        assert!(body.get("output_config").is_none());
    }

    /// A history a model left a string in — its arguments wrapped once more
    /// than the protocol asks — travels as no call at all: the call and the
    /// result that answered it become one note, saying what was sent, that
    /// the tool never ran, and to call again. The model meets its own
    /// failure as words.
    #[test]
    fn a_tool_calls_string_input_becomes_a_note_the_model_can_read() {
        #[derive(schemars::JsonSchema)]
        struct Probe {}

        let prompts = vec![
            Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "toolu_1".into(),
                    name: "persona".into(),
                    input: Value::String(r#"{"name": 摩卡"#.into()),
                })],
            ),
            Prompt::new(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(crate::ai::types::ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "persona".into(),
                    content: vec![plain("invalid type: string")],
                    is_error: true,
                    started_at: None,
                    ended_at: None,
                })],
            ),
        ];
        let tools = vec![Tool {
            name: "persona".into(),
            description: "a probe".into(),
            input_schema: Schema::Object(schemars::schema_for!(Probe).schema),
        }];
        let body = body(&prompts, &tools);
        let messages = body["messages"].as_array().unwrap();
        let mut note = None;
        for message in messages {
            let content = message["content"].as_array().unwrap();
            for block in content {
                assert_ne!(
                    block["type"], "tool_use",
                    "a broken call travels as no call"
                );
                if block["type"] == "text" {
                    note = Some(block["text"].as_str().unwrap().to_string());
                }
            }
        }
        let note = note.expect("the broken call becomes a note");
        assert!(note.contains("persona"), "{note}");
        assert!(note.contains("字符串"), "{note}");
        assert!(note.contains("重新调用"), "{note}");
    }

    #[test]
    fn adjacent_user_turns_merge_into_one() {
        let body = body(
            &[
                Prompt::new(
                    Role::Assistant,
                    vec![ContentBlock::ToolCall(ToolCall {
                        id: "toolu_1".into(),
                        name: "bash".into(),
                        input: json!({}),
                    })],
                ),
                Prompt::new(Role::ToolResult, vec![answer("a")]),
                Prompt::new(Role::ToolResult, vec![answer("b")]),
                Prompt::new(Role::User, vec![plain("go on")]),
            ],
            &[],
        );
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["role"], "user");
        let content = messages[1]["content"].as_array().unwrap();
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[0]["content"][0]["text"], "a");
        assert_eq!(content[2]["text"], "go on");
    }

    #[test]
    fn cache_breakpoints_sit_on_system_tools_and_newest_message() {
        #[derive(schemars::JsonSchema)]
        struct Probe {}

        let body = body(
            &[
                Prompt::new(Role::System, vec![plain("be brief")]),
                Prompt::new(Role::User, vec![plain("hi")]),
            ],
            &[Tool {
                name: "probe".into(),
                description: "a probe".into(),
                input_schema: Schema::Object(schemars::schema_for!(Probe).schema),
            }],
        );
        assert_eq!(body["system"][0]["text"], "be brief");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
    }

    #[test]
    fn tool_use_lifecycle_opens_on_start_and_closes_on_block_stop() {
        let mut calls = ToolCalls::default();
        assert_eq!(
            deltas(
                &mut calls,
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"bash"}}"#,
            ),
            vec![PromptDelta::ToolCallStart(ToolCallStart {
                id: "t1".into(),
                name: "bash".into(),
            })]
        );
        assert_eq!(
            deltas(&mut calls, r#"{"type":"content_block_stop","index":2}"#),
            vec![PromptDelta::ToolCallStop(ToolCall {
                id: "t1".into(),
                name: "bash".into(),
                input: json!({}),
            })]
        );
        assert!(deltas(&mut calls, r#"{"type":"content_block_stop","index":2}"#).is_empty());
    }

    #[test]
    fn an_error_event_fails_the_stream() {
        let event: Event = serde_json::from_str(
            r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#,
        )
        .unwrap();
        assert!(matches!(
            event.deltas(&mut ToolCalls::default()),
            Err(ProviderError::Api { kind, .. }) if kind == "overloaded_error"
        ));
    }
}
