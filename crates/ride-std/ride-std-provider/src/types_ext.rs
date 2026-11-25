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

    const NAMES: [&'static str; 5] = ["low", "medium", "high", "xhigh", "max"];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .position(|candidate| *candidate == name)
            .map(|at| Self::ALL[at])
    }

    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .position(|candidate| Self::from_name(candidate) == Some(self))
            .map(|at| Self::NAMES[at])
            .unwrap_or("low")
    }
}

impl ApiType {
    pub const ALL: [Self; 3] = [
        Self::OpenaiChatComplete,
        Self::OpenaiResponses,
        Self::AnthropicMessages,
    ];

    const NAMES: [&'static str; 3] = [
        "openai_chat_complete",
        "openai_responses",
        "anthropic_messages",
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenaiChatComplete => Self::NAMES[0],
            Self::OpenaiResponses => Self::NAMES[1],
            Self::AnthropicMessages => Self::NAMES[2],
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
        // Build text and thinking runs by appending to the tail, and ignore
        // the bookkeeping deltas that do not become content.
        if let Self::Text(more) = self {
            if let Some(ContentBlock::Text(held)) = answer.last_mut() {
                held.push_str(&more);
            } else {
                answer.push(ContentBlock::Text(more));
            }
            return;
        }
        if let Self::Thinking(more) = self {
            match answer.last_mut() {
                Some(ContentBlock::Thinking(held)) => {
                    held.text.push_str(&more.text);
                    if held.signature.is_none() {
                        held.signature = more.signature;
                    }
                }
                _ => answer.push(ContentBlock::Thinking(more)),
            }
            return;
        }
        if let Self::ToolCallStop(call) = self {
            answer.push(ContentBlock::ToolCall(call));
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
