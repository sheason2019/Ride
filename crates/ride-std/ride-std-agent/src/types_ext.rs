//! Minimal helpers on the generated `ride:std-provider/types` records for the
//! stateless turn and compaction runner.

use crate::ride::std_provider::types::{ContentBlock, Prompt, PromptDelta, Role, Usage};

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content,
            extra_json: None,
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
