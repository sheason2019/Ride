//! Helpers on the generated `ride:std-provider/types` records: constructors and
//! accessors a document write and read share.
//!
//! The provider's WIT records are plain data with no methods, and every side
//! that builds one needs the same few: an empty usage, a prompt from a role and
//! its blocks, a tool call from the JSON a model sent. They live here so a
//! caller of this module writes them the way the workspace always has.

use crate::ride::std_provider::types::*;
use serde_json::Value;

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

    pub fn with_extra(role: Role, content: Vec<ContentBlock>, extra: crate::types::Extra) -> Self {
        Self {
            role,
            content,
            extra_json: (!extra.is_empty())
                .then(|| serde_json::to_string(&extra).unwrap_or_else(|_| "{}".into())),
        }
    }

    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        Self::new(
            Role::ToolResult,
            results.into_iter().map(ContentBlock::ToolResult).collect(),
        )
    }

    pub fn extra(&self) -> crate::types::Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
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
