//! Ergonomic helpers on the WIT-generated protocol types.
//!
//! The generated records carry JSON as strings (`input_json`, `extra_json`)
//! because WIT has no `serde_json::Value`, and timestamps as RFC3339 strings.
//! These helpers are the one place that parses and prints them, so no caller
//! has to remember a field's exact spelling and no parallel hand-written
//! struct is ever introduced. The impls live in this crate, which is where
//! the generated types are defined, so every `with`-consumer sees them too.

use crate::wit::ride::std_protocol::types::*;
use serde_json::Value;
use std::collections::BTreeMap;

/// Ordered JSON object a prompt carries as channel-specific context.
pub type Extra = BTreeMap<String, Value>;

impl Usage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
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
        [
            self.input_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ]
        .into_iter()
        .flatten()
        .reduce(|a, b| a + b)
    }
}

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content,
            extra_json: None,
        }
    }

    pub fn with_extra(role: Role, content: Vec<ContentBlock>, extra: Extra) -> Self {
        Self {
            role,
            content,
            extra_json: (!extra.is_empty()).then(|| serde_json::to_string(&extra).unwrap()),
        }
    }

    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        Self::new(
            Role::ToolResult,
            results.into_iter().map(ContentBlock::ToolResult).collect(),
        )
    }

    /// The prompt's flat extra context, decoded from its JSON string.
    pub fn extra(&self) -> Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
    }

    /// Set the prompt's extra context as a JSON string.
    pub fn set_extra(&mut self, extra: &Extra) {
        self.extra_json = (!extra.is_empty()).then(|| serde_json::to_string(extra).unwrap());
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
    }
}

impl PromptDelta {
    pub fn fold_into(self, answer: &mut Vec<ContentBlock>) {
        match self {
            Self::Text(more) => match answer.last_mut() {
                Some(ContentBlock::Text(text)) => text.push_str(&more),
                _ => answer.push(ContentBlock::Text(more)),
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

impl Effort {
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::Xhigh, Self::Max];

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

impl ApiType {
    pub const ALL: [Self; 3] = [
        Self::OpenaiChatComplete,
        Self::OpenaiResponses,
        Self::AnthropicMessages,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenaiChatComplete => "openai_chat_complete",
            Self::OpenaiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }
}

impl AuthStyle {
    pub fn is_default(&self) -> bool {
        *self == Self::XApiKey
    }
}

#[allow(
    clippy::derivable_impls,
    reason = "wit-bindgen cannot derive Default on a mixed interface; the generated records need it here"
)]
impl Default for Usage {
    fn default() -> Self {
        Self {
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
        }
    }
}

#[allow(
    clippy::derivable_impls,
    reason = "wit-bindgen cannot derive Default on a mixed interface; the generated records need it here"
)]
impl Default for ToolResult {
    fn default() -> Self {
        Self {
            tool_use_id: String::new(),
            name: String::new(),
            content: Vec::new(),
            is_error: false,
            started_at: None,
            ended_at: None,
        }
    }
}

impl Default for ToolDisplayMeta {
    fn default() -> Self {
        Self {
            verb: None,
            style: ToolDisplayStyle::Code,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }
    }
}

impl Default for Role {
    fn default() -> Self {
        Self::User
    }
}

impl Default for ToolDisplayStyle {
    fn default() -> Self {
        Self::Code
    }
}

impl ToolCall {
    /// The call's arguments, decoded from their JSON string.
    pub fn input(&self) -> Value {
        serde_json::from_str(&self.input_json).unwrap_or(Value::Null)
    }

    pub fn with_input(
        id: String,
        name: String,
        input: &Value,
        display: Option<ToolDisplayMeta>,
    ) -> Self {
        Self {
            id,
            name,
            input_json: serde_json::to_string(input).unwrap_or_else(|_| "null".into()),
            display,
        }
    }
}

impl Status {
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }

    pub fn stopped(&self) -> bool {
        matches!(self, Status::Interrupted | Status::Failed(_))
    }
}

impl Default for AuthStyle {
    fn default() -> Self {
        Self::XApiKey
    }
}

impl Default for ApiType {
    fn default() -> Self {
        Self::OpenaiChatComplete
    }
}
