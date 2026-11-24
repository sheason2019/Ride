//! The OpenAI responses wire format: the request a conversation is sent as, and
//! the events a reply streams back as. Each wire type sits with the conversion
//! that makes or reads it.

use crate::protocol::{StreamEvent, ToolCalls, image_url, text};
use ride_std_core::error::ProviderError;
use ride_std_core::types::{
    ContentBlock, FinishReason, Prompt, PromptDelta, Role, Thinking, Tool, ToolCall, ToolResult,
    Usage,
};
use ride_std_core::types::{Effort, ModelConfig};
use schemars::schema::Schema;
use serde::{Deserialize, Serialize};

// ----- request --------------------------------------------------------------

#[derive(Serialize)]
pub(super) struct Request<'a> {
    model: &'a str,
    max_output_tokens: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    instructions: String,
    input: Vec<Item<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<FunctionTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    stream: bool,
    /// The conversation is sent whole every time. An item kept server-side
    /// would be named by an id, which a request that keeps nothing refuses.
    store: bool,
    reasoning: ReasoningConfig,
    include: [&'static str; 1],
}

impl<'a> Request<'a> {
    pub(super) fn new(
        model: &'a ModelConfig,
        prompts: &'a [Prompt],
        tools: &'a [Tool],
        disable_tools: bool,
    ) -> Self {
        let instructions = prompts
            .iter()
            .filter(|p| p.role == Role::System)
            .map(|p| text(&p.content))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        Request {
            model: &model.id,
            max_output_tokens: model.max_output_tokens,
            instructions,
            input: mend_broken_calls(prompts.iter().flat_map(Item::from_prompt).collect()),
            tools: tools.iter().map(FunctionTool::from).collect(),
            tool_choice: (disable_tools && !tools.is_empty()).then_some("none"),
            stream: true,
            store: false,
            reasoning: ReasoningConfig {
                summary: "auto",
                effort: model.effort,
            },
            include: ["reasoning.encrypted_content"],
        }
    }
}

#[derive(Serialize)]
struct ReasoningConfig {
    summary: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<Effort>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Item<'a> {
    Message {
        role: WireRole,
        content: Content<'a>,
    },
    Reasoning {
        summary: Vec<Summary<'a>>,
        encrypted_content: &'a str,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        /// The arguments as JSON text.
        arguments: String,
    },
    FunctionCallOutput {
        call_id: &'a str,
        output: Content<'a>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum WireRole {
    User,
    Assistant,
}

impl<'a> Item<'a> {
    /// The items a prompt is. A system prompt is the instructions, no item, and
    /// a user prompt with nothing to send is none either.
    fn from_prompt(prompt: &'a Prompt) -> Vec<Self> {
        let blocks = &prompt.content;
        match prompt.role {
            Role::System => vec![],
            Role::User if blocks.is_empty() => vec![],
            Role::User => vec![Item::Message {
                role: WireRole::User,
                content: blocks.as_slice().into(),
            }],
            Role::Assistant => blocks.iter().filter_map(Item::from_answer).collect(),
            Role::ToolResult => blocks
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::ToolResult(ToolResult {
                        tool_use_id,
                        content,
                        ..
                    }) => Some(Item::FunctionCallOutput {
                        call_id: tool_use_id,
                        output: content.as_slice().into(),
                    }),
                    _ => None,
                })
                .collect(),
        }
    }
}

impl<'a> Item<'a> {
    /// The item a block of a reply is sent back as. Thinking without encrypted
    /// content is none: the API takes reasoning back only as what it issued.
    fn from_answer(block: &'a ContentBlock) -> Option<Self> {
        Some(match block {
            ContentBlock::Text { text } if !text.is_empty() => Item::Message {
                role: WireRole::Assistant,
                content: Content::Text(text.clone()),
            },
            ContentBlock::Thinking(Thinking { text, signature }) => Item::Reasoning {
                summary: Some(text.as_str())
                    .filter(|t| !t.trim().is_empty())
                    .map(|text| Summary::SummaryText { text })
                    .into_iter()
                    .collect(),
                encrypted_content: signature.as_deref().filter(|s| !s.trim().is_empty())?,
            },
            ContentBlock::ToolCall(ToolCall {
                id, name, input, ..
            }) => Item::FunctionCall {
                call_id: id,
                name,
                arguments: input.to_string(),
            },
            _ => return None,
        })
    }
}

/// A function call whose arguments read as no JSON object — with the output
/// that answered it — becomes one note, in the user's voice, saying what was
/// sent and that the tool never ran. The model meets its own failure as
/// words, and the endpoint never sees the call it would reject: an arguments
/// string that is no object is a request the API answers with an error.
fn mend_broken_calls(items: Vec<Item<'_>>) -> Vec<Item<'_>> {
    let mut broken = std::collections::HashSet::new();
    for item in &items {
        if let Item::FunctionCall {
            call_id, arguments, ..
        } = item
        {
            let reads_as_object =
                serde_json::from_str::<serde_json::Value>(arguments).is_ok_and(|v| v.is_object());
            if !reads_as_object {
                broken.insert((*call_id).to_string());
            }
        }
    }
    if broken.is_empty() {
        return items;
    }
    let mut mended = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Item::FunctionCall {
                call_id,
                name,
                arguments,
            } if broken.contains(call_id) => mended.push(Item::Message {
                role: WireRole::User,
                content: Content::Text(mend_note(name, &arguments)),
            }),
            Item::FunctionCallOutput { call_id, .. } if broken.contains(call_id) => {}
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
#[serde(tag = "type", rename_all = "snake_case")]
enum Summary<'a> {
    SummaryText { text: &'a str },
}

/// Plain text when every block is text; otherwise a list of parts.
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
            return Content::Text(text(blocks));
        }
        let parts = blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(Part::InputText { text }),
                ContentBlock::Image { source } => Some(Part::InputImage {
                    image_url: image_url(source),
                }),
                _ => None,
            })
            .collect();
        Content::Parts(parts)
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    InputText { text: &'a str },
    InputImage { image_url: String },
}

#[derive(Serialize)]
struct FunctionTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: &'a Schema,
    /// Strict is the API's default, and it refuses a schema with an optional
    /// field.
    strict: bool,
}

impl<'a> From<&'a Tool> for FunctionTool<'a> {
    fn from(tool: &'a Tool) -> Self {
        FunctionTool {
            kind: "function",
            name: tool.name.as_ref(),
            description: tool.description.as_ref(),
            parameters: &tool.input_schema,
            strict: false,
        }
    }
}

// ----- reply ----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type")]
pub(crate) enum Event {
    #[serde(rename = "response.output_item.added")]
    ItemAdded { output_index: u32, item: OutputItem },
    #[serde(rename = "response.output_item.done")]
    ItemDone { output_index: u32, item: OutputItem },
    #[serde(rename = "response.output_text.delta")]
    TextDelta { delta: String },
    #[serde(rename = "response.refusal.delta")]
    RefusalDelta { delta: String },
    #[serde(rename = "response.reasoning_summary_part.added")]
    SummaryPartAdded { summary_index: u32 },
    #[serde(rename = "response.reasoning_summary_text.delta")]
    SummaryTextDelta { delta: String },
    #[serde(rename = "response.reasoning_text.delta")]
    ReasoningTextDelta { delta: String },
    #[serde(rename = "response.function_call_arguments.delta")]
    ArgumentsDelta { output_index: u32, delta: String },
    #[serde(rename = "response.completed")]
    Completed { response: Finished },
    #[serde(rename = "response.incomplete")]
    Incomplete { response: Finished },
    #[serde(rename = "response.failed")]
    Failed { response: Finished },
    #[serde(rename = "error")]
    Error {
        code: Option<String>,
        #[serde(default)]
        message: String,
    },
    #[serde(other)]
    Other,
}

impl StreamEvent for Event {
    /// `Completed` and `Incomplete` carry the reply's last increments: they
    /// both yield and end the stream.
    fn is_done(&self) -> bool {
        matches!(self, Event::Completed { .. } | Event::Incomplete { .. })
    }

    fn deltas(self, calls: &mut ToolCalls) -> Result<Vec<PromptDelta>, ProviderError> {
        Ok(match self {
            Event::ItemAdded {
                output_index,
                item: OutputItem::FunctionCall { call_id, name, .. },
            } => vec![calls.start(output_index, call_id, name)],
            Event::ItemDone {
                output_index,
                item:
                    OutputItem::FunctionCall {
                        call_id,
                        name,
                        arguments,
                    },
            } => {
                // An endpoint that streams no call before it is done sends it
                // whole here.
                let mut deltas = Vec::new();
                if !calls.is_open(output_index) {
                    deltas.push(calls.start(output_index, call_id, name));
                    deltas.extend(calls.push(output_index, arguments));
                }
                deltas.extend(calls.stop(output_index));
                deltas
            }
            // The encrypted reasoning closes its thinking: the API takes the
            // thinking back only under it.
            Event::ItemDone {
                item:
                    OutputItem::Reasoning {
                        encrypted_content: Some(encrypted),
                    },
                ..
            } => vec![PromptDelta::Thinking(Thinking {
                text: String::new(),
                signature: Some(encrypted),
            })],
            Event::TextDelta { delta } | Event::RefusalDelta { delta } => {
                vec![PromptDelta::Text(delta)]
            }
            Event::SummaryPartAdded { summary_index } if summary_index > 0 => {
                vec![thinking("\n\n".into())]
            }
            Event::SummaryTextDelta { delta } | Event::ReasoningTextDelta { delta } => {
                vec![thinking(delta)]
            }
            Event::ArgumentsDelta {
                output_index,
                delta,
            } => calls.push(output_index, delta).into_iter().collect(),
            Event::Completed { response } => {
                let reason = if response.output.iter().any(OutputItem::is_call) {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                };
                response.finish(calls, reason)
            }
            Event::Incomplete { response } => {
                let reason = match response.incomplete_details.as_ref() {
                    Some(IncompleteDetails {
                        reason: Some(reason),
                    }) if reason == "max_output_tokens" => FinishReason::Length,
                    details => FinishReason::Other(
                        details.and_then(|d| d.reason.clone()).unwrap_or_default(),
                    ),
                };
                response.finish(calls, reason)
            }
            Event::Failed { response } => {
                return Err(response.error.unwrap_or_default().into());
            }
            Event::Error { code, message } => return Err(ApiError { code, message }.into()),
            Event::ItemAdded { .. }
            | Event::ItemDone { .. }
            | Event::SummaryPartAdded { .. }
            | Event::Other => vec![],
        })
    }
}

fn thinking(text: String) -> PromptDelta {
    PromptDelta::Thinking(Thinking {
        text,
        signature: None,
    })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum OutputItem {
    FunctionCall {
        call_id: String,
        name: String,
        #[serde(default)]
        arguments: String,
    },
    Reasoning {
        encrypted_content: Option<String>,
    },
    #[serde(other)]
    Other,
}

impl OutputItem {
    fn is_call(&self) -> bool {
        matches!(self, OutputItem::FunctionCall { .. })
    }
}

/// The response as it ends.
#[derive(Deserialize)]
pub(super) struct Finished {
    #[serde(default)]
    output: Vec<OutputItem>,
    usage: Option<WireUsage>,
    incomplete_details: Option<IncompleteDetails>,
    error: Option<ApiError>,
}

impl Finished {
    /// Its counts, the calls left open stopped, and why it ended.
    fn finish(self, calls: &mut ToolCalls, reason: FinishReason) -> Vec<PromptDelta> {
        self.usage
            .map(|usage| PromptDelta::Usage(usage.into()))
            .into_iter()
            .chain(calls.stop_all())
            .chain([PromptDelta::Finish(reason)])
            .collect()
    }
}

#[derive(Deserialize)]
pub(super) struct IncompleteDetails {
    reason: Option<String>,
}

/// Compatible endpoints may leave out either field.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct ApiError {
    code: Option<String>,
    message: String,
}

impl From<ApiError> for ProviderError {
    fn from(ApiError { code, message }: ApiError) -> Self {
        ProviderError::Api {
            kind: code.unwrap_or_else(|| "error".into()),
            message,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct WireUsage {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    input_tokens_details: Option<InputTokensDetails>,
}

#[derive(Deserialize)]
struct InputTokensDetails {
    cached_tokens: Option<u32>,
    cache_write_tokens: Option<u32>,
}

impl From<WireUsage> for Usage {
    /// The API counts cache reads and writes inside `input_tokens`; the input
    /// billed in full excludes them, so they are split out here.
    fn from(usage: WireUsage) -> Self {
        let details = usage.input_tokens_details;
        let read = details.as_ref().and_then(|d| d.cached_tokens);
        let write = details.and_then(|d| d.cache_write_tokens);
        let cached = read.unwrap_or(0) + write.unwrap_or(0);
        Usage {
            input_tokens: Usage::counted(
                usage.input_tokens.map(|input| input.saturating_sub(cached)),
            ),
            output_tokens: Usage::counted(usage.output_tokens),
            cache_read_tokens: read,
            cache_write_tokens: write,
        }
    }
}
