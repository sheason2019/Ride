//! Workspace helpers on the generated `ride:std-provider/types` records.

use crate::ride::std_provider::types::*;
use serde_json::Value;
use std::collections::BTreeMap;

pub type Extra = BTreeMap<String, Value>;

impl Usage {
    pub fn empty() -> Self {
        Self {
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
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
        if let Some(count) = newer.input_tokens.filter(|count| *count > 0) {
            self.input_tokens = Some(count);
        }
        if let Some(count) = newer.output_tokens.filter(|count| *count > 0) {
            self.output_tokens = Some(count);
        }
        if newer.cache_read_tokens.is_some() {
            self.cache_read_tokens = newer.cache_read_tokens;
        }
        if newer.cache_write_tokens.is_some() {
            self.cache_write_tokens = newer.cache_write_tokens;
        }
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

    pub fn extra(&self) -> Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
    }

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

impl Effort {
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

impl ToolResult {
    pub fn empty() -> Self {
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

impl Default for ToolDisplayStyle {
    fn default() -> Self {
        Self::Code
    }
}

impl ToolCall {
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

    pub fn input(&self) -> Value {
        serde_json::from_str(&self.input_json).unwrap_or(Value::Null)
    }
}
