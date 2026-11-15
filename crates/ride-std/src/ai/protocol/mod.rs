//! The wire protocols an endpoint can speak (`openai_chat_complete`,
//! `openai_responses`, `anthropic_messages`), purely decoupled from transport.

mod anthropic;
mod openai;
mod responses;

use crate::ai::config::{ApiType, ModelConfig, ProviderConfig};
use crate::ai::error::ProviderError;
use crate::ai::types::{
    ContentBlock, ImageSource, Prompt, PromptDelta, Tool, ToolCall, ToolCallArgument, ToolCallStart,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;

/// The wire format an endpoint speaks, bound to one [`ProviderConfig`].
pub struct Protocol {
    endpoint: ProviderConfig,
}

impl Protocol {
    /// Bind the protocol `endpoint` names to it.
    pub fn new(endpoint: &ProviderConfig) -> Self {
        Self {
            endpoint: endpoint.clone(),
        }
    }

    /// Builds the `(url, headers, body)` triple for an HTTP SSE request.
    pub fn http_spec(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: &[Prompt],
        tools: &[Tool],
    ) -> (String, Vec<(String, String)>, Value) {
        let endpoint = &self.endpoint;
        match endpoint.api_type {
            ApiType::OpenAiChatComplete => (
                format!("{}/chat/completions", endpoint.base_url),
                vec![(
                    "authorization".into(),
                    format!("Bearer {}", endpoint.api_key),
                )],
                openai::body(model, prompts, tools),
            ),
            ApiType::OpenAiResponses => (
                format!("{}/responses", endpoint.base_url),
                vec![(
                    "authorization".into(),
                    format!("Bearer {}", endpoint.api_key),
                )],
                responses::body(model, prompts, tools),
            ),
            ApiType::AnthropicMessages => (
                format!("{}/v1/messages", endpoint.base_url),
                anthropic::headers(endpoint, session),
                anthropic::body(model, prompts, tools),
            ),
        }
    }

    /// Parses one SSE `data` frame into [`PromptDelta`]s, returning `Ok(None)`
    /// when the stream end sentinel (`[DONE]`) is reached.
    pub fn step_frame(
        &self,
        calls: &mut ToolCalls,
        data: &str,
    ) -> Result<Option<Vec<PromptDelta>>, ProviderError> {
        match self.endpoint.api_type {
            ApiType::OpenAiChatComplete => openai::step(calls, data),
            ApiType::OpenAiResponses => responses::step(calls, data),
            ApiType::AnthropicMessages => anthropic::step(calls, data),
        }
    }

    /// Parses a complete slice of SSE `data` frames into [`PromptDelta`]s.
    pub fn parse_frames(&self, frames: &[String]) -> Result<Vec<PromptDelta>, ProviderError> {
        match self.endpoint.api_type {
            ApiType::OpenAiChatComplete => openai::parse(frames),
            ApiType::OpenAiResponses => responses::parse(frames),
            ApiType::AnthropicMessages => anthropic::parse(frames),
        }
    }
}

pub(super) fn parse_frame<E: StreamEvent>(
    calls: &mut ToolCalls,
    data: &str,
) -> Result<Option<Vec<PromptDelta>>, ProviderError> {
    if Some(data) == E::DONE {
        return Ok(None);
    }
    let deltas = serde_json::from_str::<E>(data)?.deltas(calls)?;
    Ok(Some(deltas))
}

pub(super) fn parse_frames<E: StreamEvent>(
    frames: &[String],
) -> Result<Vec<PromptDelta>, ProviderError> {
    let mut calls = ToolCalls::default();
    let mut deltas = Vec::new();
    for data in frames {
        let Some(more) = parse_frame::<E>(&mut calls, data)? else {
            break;
        };
        deltas.extend(more);
    }
    deltas.extend(calls.stop_all());
    Ok(deltas)
}

/// The text blocks of a content list, concatenated.
fn text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// An image as OpenAI takes it: its URL, or its data as a data URL.
fn image_url(source: &ImageSource) -> String {
    match source {
        ImageSource::Url { url } => url.clone(),
        ImageSource::Base64 { media_type, data } => format!("data:{media_type};base64,{data}"),
    }
}

/// One server-sent event of a protocol's reply stream.
pub(super) trait StreamEvent: DeserializeOwned + Send {
    /// The payload that ends the stream, for protocols that send one.
    const DONE: Option<&'static str> = None;

    /// The increments of the answer this event carries. `calls` holds the tool
    /// calls the reply has open.
    fn deltas(self, calls: &mut ToolCalls) -> Result<Vec<PromptDelta>, ProviderError>;
}

/// The tool calls a reply has started and not yet stopped, by the index the
/// protocol numbers them with. Each change returns the increment reporting it.
#[derive(Default)]
pub struct ToolCalls(BTreeMap<u32, OpenCall>);

struct OpenCall {
    id: String,
    name: String,
    /// The arguments so far, as raw JSON text.
    arguments: String,
}

impl ToolCalls {
    pub(super) fn is_open(&self, index: u32) -> bool {
        self.0.contains_key(&index)
    }

    pub(super) fn start(&mut self, index: u32, id: String, name: String) -> PromptDelta {
        let call = OpenCall {
            id: id.clone(),
            name: name.clone(),
            arguments: String::new(),
        };
        self.0.insert(index, call);
        PromptDelta::ToolCallStart(ToolCallStart { id, name })
    }

    /// `None` when no call is open at `index`.
    pub(super) fn push(&mut self, index: u32, partial_json: String) -> Option<PromptDelta> {
        let call = self.0.get_mut(&index)?;
        call.arguments.push_str(&partial_json);
        Some(PromptDelta::ToolCallArgument(ToolCallArgument {
            id: call.id.clone(),
            partial_json,
        }))
    }

    /// `None` when no call is open at `index`.
    pub(super) fn stop(&mut self, index: u32) -> Option<PromptDelta> {
        self.0.remove(&index).map(OpenCall::stop)
    }

    /// Stops every open call, in index order.
    pub fn stop_all(&mut self) -> Vec<PromptDelta> {
        std::mem::take(&mut self.0)
            .into_values()
            .map(OpenCall::stop)
            .collect()
    }
}

impl OpenCall {
    fn stop(self) -> PromptDelta {
        let input = match serde_json::from_str(&self.arguments) {
            Ok(input) => input,
            Err(_) if self.arguments.trim().is_empty() => Value::Object(Default::default()),
            Err(_) => Value::String(self.arguments),
        };
        PromptDelta::ToolCallStop(ToolCall {
            id: self.id,
            name: self.name,
            input,
        })
    }
}
