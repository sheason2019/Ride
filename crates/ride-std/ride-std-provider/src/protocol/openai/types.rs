//! The OpenAI chat completions wire format: the request a conversation is sent
//! as, and the chunks a reply streams back as. Each wire type sits with the
//! conversion that makes or reads it.

use crate::protocol::{StreamEvent, ToolCalls, image_url, text};
use ride_std_core::error::ProviderError;
use ride_std_core::types::{
    ContentBlock, FinishReason, ImageSource, Prompt, PromptDelta, Role, Thinking, Tool, Usage,
};
use ride_std_core::types::{Effort, ModelConfig};
use schemars::schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ----- request --------------------------------------------------------------

#[derive(Serialize)]
pub(super) struct Request<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<Effort>,
    messages: Vec<Message<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<FunctionTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    stream: bool,
    stream_options: StreamOptions,
}

impl<'a> Request<'a> {
    pub(super) fn new(
        model: &'a ModelConfig,
        prompts: &'a [Prompt],
        tools: &'a [Tool],
        disable_tools: bool,
    ) -> Self {
        Request {
            model: &model.id,
            max_tokens: model.max_output_tokens,
            reasoning_effort: model.effort,
            // An empty prompt says nothing, and the API refuses an empty message.
            messages: mend_broken_calls(
                prompts
                    .iter()
                    .filter(|p| !p.content.is_empty())
                    .flat_map(Message::from_prompt)
                    .collect(),
            ),
            tools: tools.iter().map(FunctionTool::from).collect(),
            tool_choice: (disable_tools && !tools.is_empty()).then_some("none"),
            stream: true,
            stream_options: StreamOptions {
                include_usage: true,
            },
        }
    }
}

/// The conversation with its broken calls mended: a tool call whose
/// arguments read as no JSON travels as no call at all. It and the result
/// that answered it become one note, in the model's own words, saying what
/// was sent, that the tool never ran, and to call again — the model meets
/// its own failure as words.
fn mend_broken_calls(messages: Vec<Message<'_>>) -> Vec<Message<'_>> {
    let mut broken = std::collections::HashSet::new();
    for message in &messages {
        if let Message::Assistant { tool_calls, .. } = message {
            for call in tool_calls {
                let reads_as_object = serde_json::from_str::<Value>(&call.function.arguments)
                    .is_ok_and(|v| v.is_object());
                if !reads_as_object {
                    broken.insert(call.id.to_string());
                }
            }
        }
    }
    if broken.is_empty() {
        return messages;
    }
    let mut mended = Vec::with_capacity(messages.len());
    for message in messages {
        match message {
            Message::Assistant {
                content,
                tool_calls,
                reasoning,
            } => {
                let mut notes = Vec::new();
                let kept: Vec<ToolCall> = tool_calls
                    .into_iter()
                    .filter(|call| {
                        if broken.contains(call.id) {
                            notes.push(mend_note(call.function.name, &call.function.arguments));
                            false
                        } else {
                            true
                        }
                    })
                    .collect();
                if content.is_some() || !kept.is_empty() {
                    mended.push(Message::Assistant {
                        content,
                        tool_calls: kept,
                        reasoning,
                    });
                }
                mended.extend(
                    notes
                        .into_iter()
                        .map(|note| Message::Note { content: note }),
                );
            }
            Message::Tool {
                tool_call_id,
                name,
                content,
            } => {
                if !broken.contains(tool_call_id) {
                    mended.push(Message::Tool {
                        tool_call_id,
                        name,
                        content,
                    });
                }
            }
            other => mended.push(other),
        }
    }
    mended
}

/// The note a broken call becomes, in words the model can act on.
fn mend_note(name: &str, arguments: &str) -> String {
    let received = if arguments.trim_start().starts_with('"') {
        format!(
            "一个 JSON 字符串（{} 字符）：{}",
            arguments.chars().count(),
            truncate(arguments, 160)
        )
    } else {
        format!("一段不是 JSON 的文本：{}", truncate(arguments, 160))
    };
    format!(
        "工具调用未执行：你调用 `{name}` 的参数不是合法 JSON object（收到的是{received}）。请用合法 JSON object 重新调用。"
    )
}

/// The start of `text`, cut at a character boundary near `max`.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum Message<'a> {
    System {
        content: Content<'a>,
    },
    User {
        content: Content<'a>,
    },
    Assistant {
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall<'a>>,
        #[serde(flatten)]
        reasoning: Option<Reasoning>,
    },
    Tool {
        tool_call_id: &'a str,
        name: &'a str,
        content: String,
    },
    /// What a tool call whose arguments read as no JSON became: the call
    /// and the result that answered it, as words the model can act on.
    #[serde(rename = "user")]
    Note {
        content: String,
    },
}

impl<'a> Message<'a> {
    fn from_prompt(prompt: &'a Prompt) -> Vec<Self> {
        let blocks = &prompt.content;
        match prompt.role {
            Role::System => vec![Message::System {
                content: blocks.as_slice().into(),
            }],
            Role::User => vec![Message::User {
                content: blocks.as_slice().into(),
            }],
            Role::Assistant => vec![Message::Assistant {
                content: Some(text(blocks)).filter(|text| !text.is_empty()),
                tool_calls: blocks.iter().filter_map(ToolCall::from_content).collect(),
                reasoning: Reasoning::from_content(blocks),
            }],
            // The API wants the answers to a reply's calls in an unbroken run of
            // tool messages, and a tool message holds text only. The answers'
            // images follow the run, in one user message.
            Role::ToolResult => {
                let mut messages = Vec::with_capacity(blocks.len() + 1);
                let mut images = Vec::new();
                for answer in blocks {
                    let ContentBlock::ToolResult(ride_std_core::types::ToolResult {
                        tool_use_id,
                        name,
                        content,
                        ..
                    }) = answer
                    else {
                        continue;
                    };
                    messages.push(Message::Tool {
                        tool_call_id: tool_use_id,
                        name,
                        content: text(content),
                    });
                    images.extend(
                        content
                            .iter()
                            .filter(|b| matches!(b, ContentBlock::Image { .. }))
                            .filter_map(Part::from_content),
                    );
                }
                if !images.is_empty() {
                    messages.push(Message::User {
                        content: Content::Parts(images),
                    });
                }
                messages
            }
        }
    }
}

/// Plain text when every block is text, which every compatible endpoint takes;
/// otherwise a list of parts.
#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(String),
    Parts(Vec<Part<'a>>),
}

impl<'a> From<&'a [ContentBlock]> for Content<'a> {
    fn from(blocks: &'a [ContentBlock]) -> Self {
        if blocks
            .iter()
            .all(|b| matches!(b, ContentBlock::Text { .. }))
        {
            Content::Text(text(blocks))
        } else {
            Content::Parts(blocks.iter().filter_map(Part::from_content).collect())
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    Text { text: &'a str },
    ImageUrl { image_url: ImageUrl },
}

impl<'a> Part<'a> {
    /// The part a text or image block is sent as. Other blocks are no part.
    fn from_content(block: &'a ContentBlock) -> Option<Self> {
        match block {
            ContentBlock::Text { text } => Some(Part::Text { text }),
            ContentBlock::Image { source } => Some(Part::ImageUrl {
                image_url: source.into(),
            }),
            _ => None,
        }
    }
}

#[derive(Serialize)]
struct ImageUrl {
    url: String,
}

impl From<&ImageSource> for ImageUrl {
    fn from(source: &ImageSource) -> Self {
        ImageUrl {
            url: image_url(source),
        }
    }
}

#[derive(Serialize)]
struct ToolCall<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: CallFunction<'a>,
}

#[derive(Serialize)]
struct CallFunction<'a> {
    name: &'a str,
    /// The arguments as JSON text.
    arguments: String,
}

impl<'a> ToolCall<'a> {
    /// The call a tool call block is sent as. Other blocks are no call.
    fn from_content(block: &'a ContentBlock) -> Option<Self> {
        let ContentBlock::ToolCall(ride_std_core::types::ToolCall {
            id, name, input, ..
        }) = block
        else {
            return None;
        };
        Some(ToolCall {
            id,
            kind: "function",
            function: CallFunction {
                name,
                arguments: input.to_string(),
            },
        })
    }
}

/// Reasoning text, under the field the endpoint sent it in. Endpoints disagree
/// on the field, so its name rides along as the thinking block's signature, and
/// a replay sends the text back under it.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Reasoning {
    ReasoningContent(String),
    Reasoning(String),
}

impl Reasoning {
    /// A reply's thinking, joined, under the field it arrived in.
    fn from_content(blocks: &[ContentBlock]) -> Option<Self> {
        let text = blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Thinking(thinking) => Some(thinking.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        if text.trim().is_empty() {
            return None;
        }
        let field = blocks.iter().find_map(|b| match b {
            ContentBlock::Thinking(thinking) => thinking.signature.as_deref(),
            _ => None,
        });
        Some(match field {
            Some("reasoning") => Reasoning::Reasoning(text),
            _ => Reasoning::ReasoningContent(text),
        })
    }
}

impl From<Reasoning> for PromptDelta {
    fn from(reasoning: Reasoning) -> Self {
        let (text, field) = match reasoning {
            Reasoning::ReasoningContent(text) => (text, "reasoning_content"),
            Reasoning::Reasoning(text) => (text, "reasoning"),
        };
        PromptDelta::Thinking(Thinking {
            text,
            signature: Some(field.into()),
        })
    }
}

#[derive(Serialize)]
struct FunctionTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: FunctionSpec<'a>,
}

#[derive(Serialize)]
struct FunctionSpec<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Schema,
}

impl<'a> From<&'a Tool> for FunctionTool<'a> {
    fn from(tool: &'a Tool) -> Self {
        FunctionTool {
            kind: "function",
            function: FunctionSpec {
                name: tool.name.as_ref(),
                description: tool.description.as_ref(),
                parameters: &tool.input_schema,
            },
        }
    }
}

// ----- reply ----------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    usage: Option<WireUsage>,
    error: Option<ChunkError>,
}

impl StreamEvent for Chunk {
    const DONE: Option<&'static str> = Some("[DONE]");

    fn deltas(self, calls: &mut ToolCalls) -> Result<Vec<PromptDelta>, ProviderError> {
        let Chunk {
            choices,
            usage,
            error,
        } = self;
        if let Some(error) = error {
            return Err(error.into());
        }
        let mut deltas: Vec<PromptDelta> = usage
            .map(|usage| PromptDelta::Usage(usage.into()))
            .into_iter()
            .collect();
        let Some(Choice {
            delta,
            finish_reason,
        }) = choices.into_iter().next()
        else {
            return Ok(deltas);
        };

        let Delta {
            content,
            reasoning_content,
            reasoning,
            tool_calls,
        } = delta;
        deltas.extend(content.filter(|t| !t.is_empty()).map(PromptDelta::Text));
        let reasoning = reasoning_content
            .filter(|t| !t.is_empty())
            .map(Reasoning::ReasoningContent)
            .or_else(|| {
                reasoning
                    .filter(|t| !t.is_empty())
                    .map(Reasoning::Reasoning)
            });
        deltas.extend(reasoning.map(PromptDelta::from));

        for ToolCallDelta {
            index,
            id,
            function,
        } in tool_calls
        {
            let FunctionDelta { name, arguments } = function.unwrap_or_default();
            if !calls.is_open(index) {
                // Some compatible endpoints omit call ids. The index is unique
                // within a reply, so it stands in.
                let id = id.unwrap_or_else(|| format!("tool_call_{index}"));
                deltas.push(calls.start(index, id, name.unwrap_or_default()));
            }
            deltas.extend(
                arguments
                    .filter(|a| !a.is_empty())
                    .and_then(|a| calls.push(index, a)),
            );
        }

        // Calls stop only with the reply, and they stop before it finishes.
        if let Some(reason) = finish_reason {
            deltas.extend(calls.stop_all());
            deltas.push(PromptDelta::Finish(reason.into()));
        }
        Ok(deltas)
    }
}

/// Compatible endpoints may leave out either field.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ChunkError {
    #[serde(rename = "type")]
    kind: String,
    message: String,
}

impl From<ChunkError> for ProviderError {
    fn from(ChunkError { kind, message }: ChunkError) -> Self {
        ProviderError::Api { kind, message }
    }
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    finish_reason: Option<StopReason>,
}

#[derive(Deserialize, Default)]
struct Delta {
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolCallDelta>,
}

#[derive(Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    index: u32,
    id: Option<String>,
    function: Option<FunctionDelta>,
}

#[derive(Deserialize, Default)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Deserialize)]
#[serde(transparent)]
struct StopReason(String);

impl From<StopReason> for FinishReason {
    fn from(StopReason(reason): StopReason) -> Self {
        match reason.as_str() {
            "stop" => FinishReason::Stop,
            "tool_calls" => FinishReason::ToolCalls,
            "length" => FinishReason::Length,
            other => FinishReason::Other(other.into()),
        }
    }
}

#[derive(Deserialize)]
struct WireUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
    prompt_tokens_details: Option<PromptTokensDetails>,
}

#[derive(Deserialize)]
struct PromptTokensDetails {
    cached_tokens: Option<u32>,
}

impl From<WireUsage> for Usage {
    /// OpenAI counts cached tokens inside `prompt_tokens`; the input billed in
    /// full excludes them, so they are split out here. OpenAI reports no
    /// cache writes.
    fn from(usage: WireUsage) -> Self {
        let cached = usage.prompt_tokens_details.and_then(|d| d.cached_tokens);
        Usage {
            input_tokens: Usage::counted(
                usage
                    .prompt_tokens
                    .map(|prompt| prompt.saturating_sub(cached.unwrap_or(0))),
            ),
            output_tokens: Usage::counted(usage.completion_tokens),
            cache_read_tokens: cached,
            cache_write_tokens: None,
        }
    }
}
