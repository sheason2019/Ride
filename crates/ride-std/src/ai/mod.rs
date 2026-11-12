//! Wire protocol translation (`openai_chat_complete`, `openai_responses`,
//! `anthropic_messages`) and streaming [`ProviderModule`] implementation.

pub mod error;
pub mod protocol;
pub mod types;

pub mod config {
    pub use super::types::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
}

pub use error::ProviderError;
pub use protocol::{Protocol, ToolCalls};
pub use types::{
    ApiType, AuthStyle, ContentBlock, Effort, FinishReason, ImageSource, ModelConfig, Prompt,
    PromptDelta, ProviderConfig, Role, Thinking, ToolCall, ToolCallArgument, ToolCallStart,
    ToolResult, ToolSpec, Usage,
};

use crate::platform::http as wasi_http;
use crate::platform::http::HttpSseRequest;
use crate::workspace::engine::ProviderModule;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::error::Error;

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
            let mut sse = wasi_http::sse_stream(req);
            let mut calls = ToolCalls::default();
            while let Some(data) = sse.next().await {
                let data = data.map_err(|e| -> Box<dyn Error + Send + Sync> {
                    Box::new(ProviderError::Transport(e))
                })?;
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
