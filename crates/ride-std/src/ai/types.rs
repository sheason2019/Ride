//! Conversation, streaming delta, tool schema, and provider configuration
//! models for `ride-std::ai`.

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub name: String,
    pub content: Vec<ContentBlock>,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn counted(count: Option<u32>) -> Option<u32> {
        count.filter(|count| *count > 0)
    }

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    ToolResult,
}

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self { role, content }
    }

    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        let content = results.into_iter().map(ContentBlock::ToolResult).collect();
        Self::new(Role::ToolResult, content)
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelta {
    Text(String),
    Thinking(Thinking),
    ToolCallStart(ToolCallStart),
    ToolCallArgument(ToolCallArgument),
    ToolCallStop(ToolCall),
    Usage(Usage),
    Finish(FinishReason),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallStart {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallArgument {
    pub id: String,
    pub partial_json: String,
}

impl PromptDelta {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub input_schema: Schema,
}

pub type Tool = ToolSpec;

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
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub id: String,
    pub max_output_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiType {
    #[serde(rename = "openai_chat_complete")]
    OpenAiChatComplete,
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

impl ApiType {
    pub const ALL: [Self; 3] = [
        Self::OpenAiChatComplete,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
    ];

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(rename = "apiType")]
    pub api_type: ApiType,
    pub base_url: String,
    pub api_key: String,
    #[serde(
        rename = "authHeader",
        default,
        skip_serializing_if = "AuthStyle::is_default"
    )]
    pub auth_style: AuthStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthStyle {
    #[default]
    #[serde(rename = "x_api_key")]
    XApiKey,
    #[serde(rename = "bearer")]
    Bearer,
}

impl AuthStyle {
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
