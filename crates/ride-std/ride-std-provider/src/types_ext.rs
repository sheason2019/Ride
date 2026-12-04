//! Small conveniences over this crate's own protocol bindings.

use crate::ride::std_provider::types::*;
use serde_json::Value;

impl Usage {
    pub fn counted(count: Option<u32>) -> Option<u32> {
        count.filter(|&n| n > 0)
    }
}

impl Effort {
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

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content,
            extra_json: None,
        }
    }
}

impl ToolCall {
    pub fn input(&self) -> Value {
        serde_json::from_str(&self.input_json).unwrap_or(Value::Null)
    }
}

#[cfg(test)]
impl Default for AuthStyle {
    fn default() -> Self {
        Self::XApiKey
    }
}

#[cfg(test)]
impl ApiType {
    pub const ALL: [Self; 3] = [
        Self::OpenaiChatComplete,
        Self::OpenaiResponses,
        Self::AnthropicMessages,
    ];
}

#[cfg(test)]
impl Prompt {
    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        Self::new(
            Role::ToolResult,
            results.into_iter().map(ContentBlock::ToolResult).collect(),
        )
    }
}

#[cfg(test)]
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
