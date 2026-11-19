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

    /// Parses one SSE `data` frame into a [`Step`]: the [`PromptDelta`]s it
    /// produced, and whether the protocol ends the stream with this frame.
    pub fn step_frame(&self, calls: &mut ToolCalls, data: &str) -> Result<Step, ProviderError> {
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

/// One step of a reply stream: the frame's [`PromptDelta`]s, and whether the
/// protocol ends the stream here. A stream that said its goodbye ends when the
/// protocol does — waiting for the transport's EOF turns a finished answer
/// into a hang.
#[derive(Debug)]
pub struct Step {
    /// The increments of the answer this frame carries.
    pub deltas: Vec<PromptDelta>,
    /// Whether the protocol ends the stream with this frame.
    pub done: bool,
}

pub(super) fn parse_frame<E: StreamEvent>(
    calls: &mut ToolCalls,
    data: &str,
) -> Result<Step, ProviderError> {
    if Some(data) == E::DONE {
        return Ok(Step {
            deltas: Vec::new(),
            done: true,
        });
    }
    let event = serde_json::from_str::<E>(data)?;
    let done = event.is_done();
    Ok(Step {
        deltas: event.deltas(calls)?,
        done,
    })
}

pub(super) fn parse_frames<E: StreamEvent>(
    frames: &[String],
) -> Result<Vec<PromptDelta>, ProviderError> {
    let mut calls = ToolCalls::default();
    let mut deltas = Vec::new();
    for data in frames {
        let step = parse_frame::<E>(&mut calls, data)?;
        deltas.extend(step.deltas);
        if step.done {
            break;
        }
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

    /// Whether this event ends the stream at the protocol level, before the
    /// transport does. A reply that said its goodbye ends the read here: the
    /// frames after it would never come.
    fn is_done(&self) -> bool {
        false
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::FinishReason;

    fn protocol(api_type: ApiType) -> Protocol {
        Protocol::new(&ProviderConfig {
            api_type,
            base_url: String::new(),
            api_key: String::new(),
            auth_style: crate::ai::config::AuthStyle::default(),
        })
    }

    /// A protocol's goodbye ends the stream: `message_stop` is done even
    /// though the connection has no EOF to offer, and `parse_frames` reads
    /// nothing past it.
    #[test]
    fn anthropic_message_stop_ends_the_stream() {
        let protocol = protocol(ApiType::AnthropicMessages);
        let delta =
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#;
        let mut calls = ToolCalls::default();
        let step = protocol
            .step_frame(&mut calls, delta)
            .expect("a delta steps");
        assert_eq!(step.deltas, vec![PromptDelta::Text("hi".into())]);
        assert!(!step.done);
        let stop = protocol
            .step_frame(&mut calls, r#"{"type":"message_stop"}"#)
            .expect("the goodbye steps");
        assert!(stop.done, "message_stop ends the stream at the protocol");
        assert!(stop.deltas.is_empty());
        let frames = protocol
            .parse_frames(&[
                delta.to_string(),
                r#"{"type":"message_stop"}"#.into(),
                delta.to_string(),
            ])
            .expect("frames parse");
        assert_eq!(
            frames,
            vec![PromptDelta::Text("hi".into())],
            "nothing is read past the goodbye"
        );
    }

    /// `response.completed` carries the reply's closing increments — its usage
    /// and why it ended — and ends the stream in the same frame.
    #[test]
    fn responses_completed_yields_deltas_and_ends_the_stream() {
        let protocol = protocol(ApiType::OpenAiResponses);
        let mut calls = ToolCalls::default();
        let step = protocol
            .step_frame(
                &mut calls,
                r#"{"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":4},"output":[]}}"#,
            )
            .expect("completed steps");
        assert!(step.done, "completed ends the stream at the protocol");
        assert!(
            step.deltas
                .contains(&PromptDelta::Finish(FinishReason::Stop)),
            "the closing frame still yields what it carries"
        );
    }
}
