//! What a conversation is made of, and what a reply streams back as. A
//! conversation is a list of [`Prompt`]s and the [`Tool`]s offered to the
//! model; a reply streams back as [`PromptDelta`]s.

use chrono::{DateTime, Utc};
use schemars::schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    Url { url: String },
    Base64 { media_type: String, data: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    Image { source: ImageSource },
    Thinking(Thinking),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thinking {
    pub text: String,
    pub signature: Option<String>,
}

/// A call the model makes to a tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The tool's arguments, parsed. Arguments that did not parse are kept as
    /// the raw text.
    pub input: Value,
}

/// A tool's answer to the call `tool_use_id`. Its content is text and image
/// blocks, in order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub name: String,
    pub content: Vec<ContentBlock>,
    pub is_error: bool,
    /// When the call began running, and when it returned; none on results
    /// written before the times were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

/// The tokens of one request, as its provider counts them. A count the
/// provider did not report is none, never zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
}

impl Usage {
    /// Whether the provider reported no count at all.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// An input or output count as reported: a gateway between the
    /// provider and here sends a zero where the provider has counted
    /// nothing yet, so a zero there is none. A cache count is not passed
    /// here — a cache the request did not touch really reads zero.
    pub fn counted(count: Option<u32>) -> Option<u32> {
        count.filter(|count| *count > 0)
    }

    /// Whether any count it carries is above zero: one made only of cache
    /// counts a request did not touch, or of nothing at all, is not a
    /// context to show yet.
    pub fn reports_a_count(&self) -> bool {
        [
            self.input_tokens,
            self.output_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ]
        .into_iter()
        .flatten()
        .any(|count| count > 0)
    }

    /// Takes what `newer` reports over what was reported before: a count it
    /// leaves out keeps its earlier value, and a zero input or output
    /// counts as left out — a zero cache count is real, and is taken.
    pub fn merge(&mut self, newer: Usage) {
        let take = |kept: &mut Option<u32>, newer: Option<u32>| {
            if let Some(count) = Self::counted(newer) {
                *kept = Some(count);
            }
        };
        let take_cache = |kept: &mut Option<u32>, newer: Option<u32>| {
            if newer.is_some() {
                *kept = newer;
            }
        };
        take(&mut self.input_tokens, newer.input_tokens);
        take(&mut self.output_tokens, newer.output_tokens);
        take_cache(&mut self.cache_read_tokens, newer.cache_read_tokens);
        take_cache(&mut self.cache_write_tokens, newer.cache_write_tokens);
    }

    /// The tokens the request's prompts took, cached or not: none if no such
    /// count was reported.
    pub fn prompt_tokens(&self) -> Option<u32> {
        let counts = [
            self.input_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ];
        counts.into_iter().flatten().reduce(|a, b| a + b)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
    Other(String),
}

/// One prompt of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The instructions the model runs under.
    System,
    User,
    /// A model's reply.
    Assistant,
    /// The answers to the tool calls of the assistant prompt before it.
    ToolResult,
}

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self { role, content }
    }

    /// The prompt that gives `results` to the tool calls before it.
    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        let content = results.into_iter().map(ContentBlock::ToolResult).collect();
        Self::new(Role::ToolResult, content)
    }

    /// The tool calls it makes, in order.
    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
    }
}

/// One increment of a reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelta {
    Text(String),
    Thinking(Thinking),
    ToolCallStart(ToolCallStart),
    ToolCallArgument(ToolCallArgument),
    /// A tool call is complete, with its arguments parsed.
    ToolCallStop(ToolCall),
    Usage(Usage),
    Finish(FinishReason),
}

/// A tool call has begun. Its arguments are not known yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallStart {
    pub id: String,
    pub name: String,
}

/// A fragment of a tool call's arguments, as raw JSON text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallArgument {
    pub id: String,
    pub partial_json: String,
}

impl PromptDelta {
    /// Writes this increment into the answer being written. Text and thinking
    /// extend a block of their kind before them; a tool call enters whole, at
    /// its stop.
    pub fn fold_into(self, answer: &mut Vec<ContentBlock>) {
        match self {
            Self::Text(more) => match answer.last_mut() {
                Some(ContentBlock::Text { text }) => text.push_str(&more),
                _ => answer.push(ContentBlock::Text { text: more }),
            },
            Self::Thinking(more) => match answer.last_mut() {
                Some(ContentBlock::Thinking(kept)) => {
                    kept.text.push_str(&more.text);
                    if kept.signature.is_none() {
                        kept.signature = more.signature;
                    }
                }
                _ => answer.push(ContentBlock::Thinking(more)),
            },
            Self::ToolCallStop(call) => answer.push(ContentBlock::ToolCall(call)),
            Self::ToolCallStart(_)
            | Self::ToolCallArgument(_)
            | Self::Usage(_)
            | Self::Finish(_) => {}
        }
    }
}

/// A tool as the model sees it. Names and descriptions are borrowed for
/// built-ins and owned for tools offered from elsewhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub input_schema: Schema,
}

/// How much work a model is asked to put into thinking before it answers.
/// Endpoints name the same ladder differently; each protocol maps these onto
/// its own field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl Effort {
    /// Every level, lowest first.
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    /// The level `name` spells, as config and agent rows store it.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::XHigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// One model an endpoint serves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// The name the endpoint knows the model by.
    pub id: String,
    pub max_output_tokens: u32,
    /// The effort the endpoint is asked for; none leaves the model's own
    /// default in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

/// The wire protocol an endpoint speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiType {
    #[serde(rename = "openai_chat_complete")]
    OpenAiChatComplete,
    /// OpenAI responses, for reasoning models: a reply's reasoning comes back
    /// encrypted and is sent back with the conversation.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

impl ApiType {
    /// Every wire protocol, in the order a form offers them.
    pub const ALL: [Self; 3] = [
        Self::OpenAiChatComplete,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
    ];

    /// The protocol's own name, as config stores it.
    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAiChatComplete => "openai_chat_complete",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }
}

impl Default for ApiType {
    fn default() -> Self {
        Self::OpenAiChatComplete
    }
}

/// One endpoint, as the user writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(rename = "apiType")]
    pub api_type: ApiType,
    pub base_url: String,
    pub api_key: String,
    /// How the endpoint reads the API key: `x-api-key`, like the official
    /// Anthropic API, or `Authorization: Bearer`, like gateways that only
    /// accept the latter. Absent from config means `x-api-key`.
    #[serde(
        rename = "authHeader",
        default,
        skip_serializing_if = "AuthStyle::is_default"
    )]
    pub auth_style: AuthStyle,
}

/// The header an endpoint reads its API key off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthStyle {
    #[default]
    #[serde(rename = "x_api_key")]
    XApiKey,
    #[serde(rename = "bearer")]
    Bearer,
}

impl AuthStyle {
    /// Whether serializing this style adds nothing to config.
    pub fn is_default(&self) -> bool {
        *self == Self::XApiKey
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_extends_text_and_a_call_enters_at_its_stop() {
        let mut answer = Vec::new();
        for delta in [
            PromptDelta::Text("hel".into()),
            PromptDelta::Text("lo".into()),
            PromptDelta::ToolCallStart(ToolCallStart {
                id: "c1".into(),
                name: "bash".into(),
            }),
            PromptDelta::ToolCallStop(ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                input: json!({}),
            }),
            PromptDelta::Text("after".into()),
        ] {
            delta.fold_into(&mut answer);
        }
        assert_eq!(
            answer,
            vec![
                ContentBlock::Text {
                    text: "hello".into()
                },
                ContentBlock::ToolCall(ToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    input: json!({}),
                }),
                ContentBlock::Text {
                    text: "after".into()
                },
            ]
        );
    }

    #[test]
    fn a_later_report_keeps_the_counts_it_leaves_out() {
        let mut usage = Usage {
            input_tokens: Some(100),
            output_tokens: Some(1),
            cache_read_tokens: Some(0),
            cache_write_tokens: None,
        };
        usage.merge(Usage {
            output_tokens: Some(42),
            ..Usage::default()
        });
        assert_eq!(
            usage,
            Usage {
                input_tokens: Some(100),
                output_tokens: Some(42),
                cache_read_tokens: Some(0),
                cache_write_tokens: None,
            }
        );
        assert_eq!(usage.prompt_tokens(), Some(100));
        assert_eq!(Usage::default().prompt_tokens(), None);
    }

    #[test]
    fn thinking_keeps_the_first_signature() {
        let mut answer = Vec::new();
        for signature in [None, Some("s1"), Some("s2")] {
            PromptDelta::Thinking(Thinking {
                text: "x".into(),
                signature: signature.map(Into::into),
            })
            .fold_into(&mut answer);
        }
        assert_eq!(
            answer,
            vec![ContentBlock::Thinking(Thinking {
                text: "xxx".into(),
                signature: Some("s1".into()),
            })]
        );
    }
}
