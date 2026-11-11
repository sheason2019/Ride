//! Wire protocol translation (`openai_chat_complete`, `openai_responses`,
//! `anthropic_messages`) and streaming [`ProviderModule`] implementation.

pub mod error;
pub mod protocol;
pub mod types;

pub mod config {
    pub use super::types::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
}

pub use error::ProviderError;
pub use protocol::{Protocol, ProviderStreamRequest, ToolCalls};
pub use types::{
    ApiType, AuthStyle, ContentBlock, Effort, FinishReason, ImageSource, ModelConfig, Prompt,
    PromptDelta, ProviderConfig, Role, Thinking, ToolCall, ToolCallArgument, ToolCallStart,
    ToolResult, ToolSpec, Usage,
};

use crate::agent::ProviderModule;
use crate::rt::HttpSseRequest;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{LazyLock, RwLock};

static PROVIDERS: LazyLock<RwLock<BTreeMap<String, ProviderConfig>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

pub fn set_providers(providers: BTreeMap<String, ProviderConfig>) {
    *PROVIDERS.write().unwrap_or_else(|e| e.into_inner()) = providers;
}

pub fn provider_names() -> Vec<String> {
    PROVIDERS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect()
}

pub fn resolve_endpoint(target: &str, provider_name: &str) -> Result<ProviderConfig, String> {
    let key = target
        .strip_prefix("ai.provider.")
        .unwrap_or(provider_name)
        .trim();
    let guard = PROVIDERS.read().unwrap_or_else(|e| e.into_inner());
    let mut endpoint = if let Some(found) = guard.get(key) {
        found.clone()
    } else if guard.len() == 1 {
        guard.values().next().expect("one provider").clone()
    } else {
        return Err(format!("unknown AI provider `{key}`"));
    };
    match target {
        "ai.openai_chat_complete" => endpoint.api_type = ApiType::OpenAiChatComplete,
        "ai.openai_responses" => endpoint.api_type = ApiType::OpenAiResponses,
        "ai.anthropic_messages" => endpoint.api_type = ApiType::AnthropicMessages,
        _ => {}
    }
    Ok(endpoint)
}

pub struct AiProvider {
    endpoint: ProviderConfig,
}

impl AiProvider {
    pub fn new(endpoint: ProviderConfig) -> Self {
        Self { endpoint }
    }
}

impl ProviderModule for AiProvider {
    fn stream(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: Vec<Prompt>,
        tools: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn Error + Send + Sync>>> {
        let protocol = Protocol::new(&self.endpoint);
        let (url, headers, body) = protocol.http_spec(model, session, &prompts, &tools);
        let req = HttpSseRequest { url, headers, body };
        Box::pin(async_stream::try_stream! {
            let mut sse = crate::rt::sse_stream(req);
            let mut calls = ToolCalls::default();
            while let Some(frame) = sse.next().await {
                let frame = frame.map_err(|e| -> Box<dyn Error + Send + Sync> {
                    Box::new(ProviderError::Transport(e))
                })?;
                let Ok(data) = String::from_utf8(frame.body) else {
                    continue;
                };
                match protocol.step_frame(&mut calls, &data) {
                    Ok(Some(deltas)) => {
                        for delta in deltas {
                            yield delta;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => Err(Box::new(err) as Box<dyn Error + Send + Sync>)?,
                }
            }
            for delta in calls.stop_all() {
                yield delta;
            }
        })
    }
}
