//! What a conversation is made of, and what a reply streams back as.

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

/// The tokens of one request, as its provider counts them.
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

/// One prompt of a conversation.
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

/// One increment of a reply.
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

/// A tool as the model sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub input_schema: Schema,
}
