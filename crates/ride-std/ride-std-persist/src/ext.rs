//! Helpers on the generated `ride:std-provider/types` records used by
//! document reads and writes.

use crate::ride::std_provider::types::*;
use serde_json::Value;

impl Usage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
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

    pub fn extra(&self) -> crate::types::Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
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
}
