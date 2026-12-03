//! The helpers this module spells on the generated `ride:std-provider/types`
//! records: the constructors a turn builds a message with, the effort names a
//! row stores, and the counters a stream merges.

use crate::ride::std_provider::types::{
    ContentBlock, Prompt, PromptDelta, Role, ToolCall, ToolDisplayStyle, ToolResult, Usage,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// The extra metadata a record carries: one extension namespace's value, or a
/// sender's line.
pub type Extra = BTreeMap<String, Value>;

mod records {
    use super::*;

    impl Usage {
        /// Whether a stream reported nothing at all: what tells a round that never
        /// counted from one that counted zeroes.
        pub fn counted(&self) -> bool {
            *self
                != Usage {
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                }
        }

        /// Folds one packet's count onto this round's, keeping the larger of the
        /// two counters a provider reports cumulatively and the newest of the two
        /// it reports as a delta.
        pub fn merge(&mut self, newer: Usage) {
            fn take(total: &mut Option<u32>, newer: Option<u32>) {
                if let Some(count) = newer.filter(|count| *count > 0) {
                    *total = Some(count);
                }
            }
            take(&mut self.input_tokens, newer.input_tokens);
            take(&mut self.output_tokens, newer.output_tokens);
            self.cache_read_tokens = newer.cache_read_tokens.or(self.cache_read_tokens);
            self.cache_write_tokens = newer.cache_write_tokens.or(self.cache_write_tokens);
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

    impl ToolCall {
        pub fn input(&self) -> Value {
            serde_json::from_str(&self.input_json).unwrap_or(Value::Null)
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
}
