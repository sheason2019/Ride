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
        let endpoint = self.endpoint.clone();
        let model = model.clone();
        let session = session.to_string();
        Box::pin(async_stream::try_stream! {
            if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                eprintln!("ai stream: begin");
            }
            let protocol = Protocol::new(&endpoint);
            let (url, headers, body) = protocol.http_spec(&model, &session, &prompts, &tools);
            if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                eprintln!("ai stream: spec ready, calling onion");
            }
            let patched = crate::onion::provider_request(
                crate::ride::std::context::ProviderRequestContext {
                    state: Vec::new(),
                    session_id: session.clone(),
                    url,
                    headers,
                    body_json: body.to_string(),
                },
            )
            .await
            .map_err(|err| -> Box<dyn Error + Send + Sync> { Box::new(ProviderError::Transport(err.message)) })?;
            let body = serde_json::from_str(&patched.body_json)
                .map_err(|err| -> Box<dyn Error + Send + Sync> { Box::new(ProviderError::Transport(err.to_string())) })?;
            if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                eprintln!("ai stream: onion done, sending");
            }
            let req = HttpSseRequest { url: patched.url, headers: patched.headers, body };
            let mut sse = wasi_http::sse_stream(req);
            let mut calls = ToolCalls::default();
            while let Some(data) = sse.next().await {
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("ai sse frame: {:?}", data.as_ref().map(|d| d.chars().take(60).collect::<String>()));
                }
                let data = data.map_err(|e| -> Box<dyn Error + Send + Sync> {
                    Box::new(ProviderError::Transport(e))
                })?;
                let step = protocol.step_frame(&mut calls, &data)?;
                for delta in step.deltas {
                    yield delta;
                }
                // The protocol said its goodbye: stop reading. The frames a
                // dead connection would never bring are not worth waiting for.
                if step.done {
                    break;
                }
            }
            for delta in calls.stop_all() {
                yield delta;
            }
        })
    }
}
