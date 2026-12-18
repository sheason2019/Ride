//! The Anthropic messages wire format: the request a conversation is sent as,
//! and the events a reply streams back as. Each wire type sits with the
//! conversion that makes or reads it.

use super::parse_frame;
use crate::protocol::ProviderError;
use crate::ride::std_provider::types::{AuthStyle, ProviderConfig};

use crate::protocol::{StreamEvent, ToolCalls};
use crate::ride::std_provider::types::ModelConfig;
use crate::ride::std_provider::types::{
    ContentBlock, FinishReason, ImageSource, Prompt, PromptDelta, Role, Thinking, ToolCall,
    ToolResult, ToolResultBlock, ToolSpec as Tool, Usage,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ----- request --------------------------------------------------------------

#[derive(Serialize)]
pub(super) struct Request<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Block<'a>>,
    messages: Vec<Message<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<ToolChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig>,
    stream: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToolChoice {
    None,
}

#[derive(Serialize)]
struct OutputConfig {
    effort: &'static str,
}

impl<'a> Request<'a> {
    pub(super) fn new(
        model: &'a ModelConfig,
        prompts: &'a [Prompt],
        tools: &'a [Tool],
        disable_tools: bool,
    ) -> Self {
        let system = prompts
            .iter()
            .filter(|p| p.role == Role::System)
            .flat_map(|p| &p.content)
            .filter(|b| matches!(b, ContentBlock::Text(_) | ContentBlock::Info(_)))
            .filter_map(Block::from_content)
            .collect();

        // Turns alternate, so adjacent turns of one role merge: tool answers and
        // the user's words after them are one user turn.
        let mut messages: Vec<Message> = Vec::with_capacity(prompts.len());
        for message in prompts.iter().filter_map(Message::from_prompt) {
            match messages.last_mut() {
                Some(last) if last.role == message.role => last.content.extend(message.content),
                _ => messages.push(message),
            }
        }

        let mut request = Request {
            model: &model.id,
            max_tokens: model.max_output_tokens,
            system,
            messages,
            tools: tools.iter().map(WireTool::from).collect(),
            tool_choice: (disable_tools && !tools.is_empty()).then_some(ToolChoice::None),
            output_config: model.effort.map(|effort| OutputConfig {
                effort: effort.name(),
            }),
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
                .and_then(|message| message.content.last_mut())
                .map(|block| &mut block.cache_control),
        ];
        for cache_control in breakpoints.into_iter().flatten() {
            *cache_control = Some(CacheControl::Ephemeral);
        }
    }
}

#[derive(Serialize)]
struct Message<'a> {
    role: WireRole,
    content: Vec<Block<'a>>,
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
        input: Value,
    },
    ToolResult {
        tool_use_id: &'a str,
        content: Vec<Block<'a>>,
        is_error: bool,
    },
}

impl<'a> Block<'a> {
    /// The block a result block is sent as (results hold only text and images).
    fn from_result(block: &'a ToolResultBlock) -> Option<Self> {
        let kind = match block {
            ToolResultBlock::Text(text) | ToolResultBlock::Info(text) => Kind::Text { text },
            ToolResultBlock::Image(source) => Kind::Image {
                source: source.into(),
            },
        };
        Some(Block {
            kind,
            cache_control: None,
        })
    }

    /// The block a content block is sent as. Thinking without a signature is
    /// none: the API takes thinking back only under the signature it issued.
    fn from_content(block: &'a ContentBlock) -> Option<Self> {
        let kind = match block {
            ContentBlock::Text(text) | ContentBlock::Info(text) => Kind::Text { text },
            ContentBlock::Image(source) => Kind::Image {
                source: source.into(),
            },
            ContentBlock::Thinking(Thinking { text, signature }) => Kind::Thinking {
                thinking: text,
                signature: signature.as_deref().filter(|s| !s.trim().is_empty())?,
            },
            ContentBlock::ToolCall(ToolCall {
                id,
                name,
                input_json,
                ..
            }) => Kind::ToolUse {
                id,
                name,
                input: serde_json::from_str(input_json).unwrap_or(Value::Null),
            },
            ContentBlock::ToolResult(ToolResult {
                tool_use_id,
                content,
                is_error,
                ..
            }) => Kind::ToolResult {
                tool_use_id,
                content: content.iter().filter_map(Block::from_result).collect(),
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
            ImageSource::Url(url) => Source::Url { url },
            ImageSource::Base64(image) => Source::Base64 {
                media_type: &image.media_type,
                data: &image.data,
            },
        }
    }
}

#[derive(Serialize)]
struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

impl<'a> From<&'a Tool> for WireTool<'a> {
    fn from(tool: &'a Tool) -> Self {
        WireTool {
            name: tool.name.as_ref(),
            description: tool.description.as_ref(),
            input_schema: serde_json::from_str(&tool.input_schema_json).unwrap_or_default(),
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
pub(crate) enum Event {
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
    MessageStop,
    Error {
        error: ApiError,
    },
    #[serde(other)]
    Other,
}

impl StreamEvent for Event {
    fn is_done(&self) -> bool {
        matches!(self, Event::MessageStop)
    }

    fn deltas(self, calls: &mut ToolCalls) -> Result<Vec<PromptDelta>, ProviderError> {
        Ok(match self {
            Event::MessageStart { message } => vec![PromptDelta::Usage(message.usage.into())],
            Event::ContentBlockStart {
                index,
                content_block: BlockStart::ToolUse { id, name },
            } => vec![calls.start(index, id, name)],
            Event::ContentBlockStart {
                content_block:
                    BlockStart::Thinking {
                        thinking,
                        signature,
                    },
                ..
            } => vec![PromptDelta::Thinking(Thinking {
                text: thinking,
                signature,
            })],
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
            } => {
                calls.push(index, &partial_json);
                vec![]
            }
            Event::ContentBlockStop { index } => calls.stop(index).into_iter().collect(),
            Event::MessageDelta { delta, usage } => usage
                .map(|usage| PromptDelta::Usage(usage.into()))
                .into_iter()
                .chain(delta.stop_reason.map(|r| PromptDelta::Finish(r.into())))
                .collect(),
            Event::Error { error } => return Err(error.into()),
            Event::ContentBlockStart { .. }
            | Event::ContentBlockDelta { .. }
            | Event::MessageStop
            | Event::Other => vec![],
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
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        signature: Option<String>,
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

// ----- protocol entrypoints -------------------------------------------------

pub(super) fn headers(endpoint: &ProviderConfig, session: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("anthropic-version".into(), "2023-06-01".into()),
        ("x-session-id".into(), session.into()),
    ];
    match endpoint.auth_style {
        AuthStyle::XApiKey => headers.push(("x-api-key".into(), endpoint.api_key.clone())),
        AuthStyle::Bearer => headers.push((
            "authorization".into(),
            format!("Bearer {}", endpoint.api_key),
        )),
    }
    headers
}

pub(super) fn body(
    model: &ModelConfig,
    prompts: &[Prompt],
    tools: &[Tool],
    disable_tools: bool,
) -> String {
    serde_json::to_string(&Request::new(model, prompts, tools, disable_tools))
        .expect("request serializes")
}

pub(super) fn step(calls: &mut ToolCalls, data: &str) -> Result<super::Step, ProviderError> {
    parse_frame::<Event>(calls, data)
}
