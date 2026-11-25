//! Small conveniences over this crate's own protocol bindings.
//!
//! The provider binds `protocol.wit` standalone, so it cannot borrow the
//! conversation crate's helper impls. These are the few methods its wire
//! translation actually calls, written directly against the generated types.

use crate::ride::std_protocol::types::*;
use serde_json::Value;

impl Usage {
    pub fn counted(count: Option<u32>) -> Option<u32> {
        count.filter(|&n| n > 0)
    }
}

impl Default for AuthStyle {
    fn default() -> Self {
        Self::XApiKey
    }
}

impl Effort {
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::Xhigh, Self::Max];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            _ => None,
        }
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

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content,
            extra_json: None,
        }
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
            _ => {}
        }
    }
}

impl Prompt {
    pub fn with_extra(
        role: Role,
        content: Vec<ContentBlock>,
        extra: std::collections::BTreeMap<String, Value>,
    ) -> Self {
        Self {
            role,
            content,
            extra_json: (!extra.is_empty()).then(|| serde_json::to_string(&extra).unwrap()),
        }
    }

    pub fn extra(&self) -> std::collections::BTreeMap<String, Value> {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
    }
}

impl ToolCall {
    pub fn input(&self) -> Value {
        serde_json::from_str(&self.input_json).unwrap_or(Value::Null)
    }
}

impl Prompt {
    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        Self::new(
            Role::ToolResult,
            results.into_iter().map(ContentBlock::ToolResult).collect(),
        )
    }
}

#[allow(
    clippy::derivable_impls,
    reason = "generated records cannot carry a derive; the manual impl is required"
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
