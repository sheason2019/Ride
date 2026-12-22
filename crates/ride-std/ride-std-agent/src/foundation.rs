//! L0 foundation types, clock/sleep helpers, retirement flag, and error
//! vocabulary for `ride-std-agent`.

use crate::ride::std_agent::events::Failure;
use crate::ride::std_provider::types::{ContentBlock, Prompt, PromptDelta, Role, Usage};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use thiserror::Error;

pub(crate) type Extra = BTreeMap<String, Value>;

static RETIRING: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_retiring() -> bool {
    RETIRING.load(Ordering::Acquire)
}

pub(crate) fn set_retiring(retiring: bool) {
    RETIRING.store(retiring, Ordering::Release);
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}

#[derive(Error, Debug)]
pub enum AgentError {
    #[error("{message}")]
    Agent {
        code: String,
        message: String,
        status: u16,
    },

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid stored json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("usage: {usage}")]
    Usage { usage: String },
}

impl AgentError {
    pub fn agent(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self::Agent {
            code: code.into(),
            message: message.into(),
            status,
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Agent { status, .. } => *status,
            Self::Usage { .. } => 400,
            Self::Json(_) | Self::Io(_) => 500,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            Self::Agent { code, .. } => code,
            Self::Io(_) => "io",
            Self::Json(_) => "json",
            Self::Usage { .. } => "usage",
        }
    }

    pub(crate) fn failure(&self) -> Failure {
        failure_with_status(self.code(), self.to_string(), self.status())
    }
}

pub(crate) fn failure(code: impl Into<String>, message: impl Into<String>) -> Failure {
    Failure {
        code: code.into(),
        message: message.into(),
        status: None,
        detail: None,
    }
}

pub(crate) fn failure_with_status(
    code: impl Into<String>,
    message: impl Into<String>,
    status: u16,
) -> Failure {
    Failure {
        status: Some(status),
        ..failure(code, message)
    }
}

pub(crate) fn unknown_agent(id: &str) -> AgentError {
    AgentError::agent("unknown_agent", format!("agent `{id}` is unknown"), 404)
}

impl Usage {
    pub const ZERO: Self = Self {
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
    };

    pub fn counted(&self) -> bool {
        *self != Self::ZERO
    }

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

    pub fn extra(&self) -> Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
    }

    pub fn set_extra(&mut self, extra: &Extra) {
        self.extra_json = (!extra.is_empty()).then(|| serde_json::to_string(extra).unwrap());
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
            Self::ToolCallStart(_) | Self::Usage(_) | Self::Finish(_) => {}
        }
    }
}
