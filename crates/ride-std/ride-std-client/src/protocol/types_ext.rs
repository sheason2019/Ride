//! Client-side helpers on the generated `ride:std-provider/types` records.

use crate::ride::std_provider::types::{
    ApiType, AuthStyle, ContentBlock, Effort, Prompt, Role, ToolCall, ToolDisplayMeta,
    ToolDisplayStyle, Usage,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// Ordered JSON object a prompt carries as channel-specific context.
pub type Extra = BTreeMap<String, Value>;

impl Prompt {
    pub fn with_extra(role: Role, content: Vec<ContentBlock>, extra: Extra) -> Self {
        Self {
            role,
            content,
            extra_json: (!extra.is_empty()).then(|| serde_json::to_string(&extra).unwrap()),
        }
    }

    pub fn extra(&self) -> Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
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

impl Usage {
    pub fn empty() -> Self {
        Self {
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
        }
    }
}

impl ToolCall {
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

impl Default for ToolDisplayStyle {
    fn default() -> Self {
        Self::Code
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
