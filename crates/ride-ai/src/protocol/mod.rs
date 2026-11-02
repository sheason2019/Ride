//! The wire protocols an endpoint can speak. A `Protocol` is bound to one
//! endpoint when it is built, and callers call `stream` on it. Each protocol
//! module owns its wire format and the request that carries it. This module
//! holds what they share: the endpoint, reading a reply off its event stream,
//! and the tool calls a reply has open.

mod anthropic;
mod openai;
mod responses;

use crate::config::{ApiType, ModelConfig, ProviderConfig};
use crate::error::ProviderError;
use crate::types::{
    ContentBlock, ImageSource, Prompt, PromptDelta, Tool, ToolCall, ToolCallArgument, ToolCallStart,
};
use futures::StreamExt;
use futures::stream::BoxStream;
use reqwest_eventsource::retry::Never;
use reqwest_eventsource::{Error as EventSourceError, Event, EventSource};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

/// The wire format an endpoint speaks, bound to the endpoint.
pub struct Protocol {
    http: reqwest::Client,
    endpoint: ProviderConfig,
}

impl Protocol {
    /// Bind the protocol `endpoint` names to it.
    pub fn new(endpoint: &ProviderConfig) -> Self {
        Self {
            http: http_client(),
            endpoint: endpoint.clone(),
        }
    }

    /// Stream the reply to `prompts` under `tools`, as increments of the answer
    /// prompt. Failures arrive as items of the stream.
    pub fn stream(
        &self,
        model: &ModelConfig,
        prompts: Vec<Prompt>,
        tools: Vec<Tool>,
    ) -> BoxStream<'static, Result<PromptDelta, ProviderError>> {
        let endpoint = &self.endpoint;
        match endpoint.api_type {
            ApiType::OpenAiChatComplete => {
                openai::stream(&self.http, endpoint, model, &prompts, &tools)
            }
            ApiType::OpenAiResponses => {
                responses::stream(&self.http, endpoint, model, &prompts, &tools)
            }
            ApiType::AnthropicMessages => {
                anthropic::stream(&self.http, endpoint, model, &prompts, &tools)
            }
        }
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        // A reply that stalls this long between events is dead.
        .read_timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(0)
        .build()
        .expect("a client with static settings builds")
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
trait StreamEvent: DeserializeOwned + Send {
    /// The payload that ends the stream, for protocols that send one.
    const DONE: Option<&'static str> = None;

    /// The increments of the answer this event carries. `calls` holds the tool
    /// calls the reply has open.
    fn deltas(self, calls: &mut ToolCalls) -> Result<Vec<PromptDelta>, ProviderError>;
}

/// Send `request` and stream its reply, read as `E` events. Failures, a refused
/// request included, arrive as items of the stream.
fn sse<E: StreamEvent>(
    request: reqwest::RequestBuilder,
) -> BoxStream<'static, Result<PromptDelta, ProviderError>> {
    Box::pin(async_stream::try_stream! {
        let mut events = EventSource::new(request).expect("a JSON body clones");
        // By default the client re-sends a request whose stream ends. A reply's
        // stream ending is the answer ending.
        events.set_retry_policy(Box::new(Never));
        let mut events = std::pin::pin!(events);
        let mut calls = ToolCalls::default();

        while let Some(event) = events.next().await {
            let data = match event {
                Ok(Event::Open) => continue,
                Ok(Event::Message(message)) => message.data,
                Err(EventSourceError::StreamEnded) => break,
                Err(err) => Err(Box::new(err))?,
            };
            if Some(data.as_str()) == E::DONE {
                break;
            }
            for delta in serde_json::from_str::<E>(&data)?.deltas(&mut calls)? {
                yield delta;
            }
        }
        // A reply cut short leaves calls open. They stop here, so none is lost.
        for delta in calls.stop_all() {
            yield delta;
        }
    })
}

/// The tool calls a reply has started and not yet stopped, by the index the
/// protocol numbers them with. Each change returns the increment reporting it.
#[derive(Default)]
struct ToolCalls(BTreeMap<u32, OpenCall>);

struct OpenCall {
    id: String,
    name: String,
    /// The arguments so far, as raw JSON text.
    arguments: String,
}

impl ToolCalls {
    fn is_open(&self, index: u32) -> bool {
        self.0.contains_key(&index)
    }

    fn start(&mut self, index: u32, id: String, name: String) -> PromptDelta {
        let call = OpenCall {
            id: id.clone(),
            name: name.clone(),
            arguments: String::new(),
        };
        self.0.insert(index, call);
        PromptDelta::ToolCallStart(ToolCallStart { id, name })
    }

    /// `None` when no call is open at `index`.
    fn push(&mut self, index: u32, partial_json: String) -> Option<PromptDelta> {
        let call = self.0.get_mut(&index)?;
        call.arguments.push_str(&partial_json);
        Some(PromptDelta::ToolCallArgument(ToolCallArgument {
            id: call.id.clone(),
            partial_json,
        }))
    }

    /// `None` when no call is open at `index`.
    fn stop(&mut self, index: u32) -> Option<PromptDelta> {
        self.0.remove(&index).map(OpenCall::stop)
    }

    /// Stops every open call, in index order.
    fn stop_all(&mut self) -> Vec<PromptDelta> {
        std::mem::take(&mut self.0)
            .into_values()
            .map(OpenCall::stop)
            .collect()
    }
}

impl OpenCall {
    /// The call, stopped, with its arguments parsed. No arguments are an empty
    /// object. An arguments text a model wrapped in a JSON string — a gateway
    /// that serializes the arguments twice, LongCat among them — is unwrapped
    /// once, so what the tool receives is the object the model meant. What
    /// still does not parse stays text, so the tool's typed input fails and
    /// its answer carries the error.
    fn stop(self) -> PromptDelta {
        let input = match serde_json::from_str(&self.arguments) {
            Ok(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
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
    use serde_json::json;

    fn stopped(arguments: &[&str]) -> PromptDelta {
        let mut calls = ToolCalls::default();
        calls.start(0, "c1".into(), "bash".into());
        for fragment in arguments {
            calls.push(0, (*fragment).into());
        }
        calls.stop(0).unwrap()
    }

    fn stop(input: Value) -> PromptDelta {
        PromptDelta::ToolCallStop(ToolCall {
            id: "c1".into(),
            name: "bash".into(),
            input,
        })
    }

    #[test]
    fn fragments_join_and_parse_when_the_call_stops() {
        assert_eq!(
            stopped(&["{\"command\":", "\"ls\"}"]),
            stop(json!({"command": "ls"}))
        );
    }

    #[test]
    fn no_arguments_become_an_empty_object() {
        assert_eq!(stopped(&[]), stop(json!({})));
    }

    #[test]
    fn arguments_that_do_not_parse_stay_as_text() {
        assert_eq!(stopped(&["{oops"]), stop(Value::String("{oops".into())));
    }

    /// A gateway that serializes the arguments twice — LongCat among them —
    /// leaves the call's text a JSON string literal. The tool receives the
    /// object the model meant, not the string around it.
    #[test]
    fn arguments_wrapped_in_a_string_are_unwrapped() {
        assert_eq!(
            stopped(&["\"{\\\"command\\\":", "\\\"ls\\\"}\""]),
            stop(serde_json::json!({"command": "ls"}))
        );
    }

    /// What the string wraps and is not an object stays text, so the tool's
    /// typed input fails and its answer carries the error.
    #[test]
    fn a_string_that_wraps_no_object_stays_as_text() {
        assert_eq!(
            stopped(&["\"just a string\""]),
            stop(Value::String("just a string".into()))
        );
    }

    #[test]
    fn a_fragment_for_no_open_call_is_dropped() {
        let mut calls = ToolCalls::default();
        assert_eq!(calls.push(3, "{}".into()), None);
        assert_eq!(calls.stop(3), None);
    }
}
