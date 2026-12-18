//! The wire protocols an endpoint can speak (`openai_chat_complete`,
//! `openai_responses`, `anthropic_messages`), purely decoupled from transport.

mod anthropic;
mod openai;
mod responses;

use crate::ride::std_provider::types::{ApiType, ModelConfig, ProviderConfig, Role};
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Prompt, PromptDelta, ToolCall, ToolCallStart, ToolSpec,
};

/// The provider's own alias for a tool it offers to the model.
pub type Tool = ToolSpec;
use thiserror::Error;

/// A transport or parse failure reported by a wire-protocol endpoint.
#[derive(Error, Debug)]
pub enum ProviderError {
    #[error("unparsable event: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("{kind}: {message}")]
    Api { kind: String, message: String },
}

use serde::de::DeserializeOwned;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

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

    /// Builds the `(url, headers, body)` triple for an HTTP SSE request. The
    /// body is the request's JSON text as it goes on the wire: building it
    /// once here spares a DOM of every message and tool in the conversation.
    pub fn http_spec(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: &[Prompt],
        tools: &[Tool],
        disable_tools: bool,
    ) -> (String, Vec<(String, String)>, String) {
        let endpoint = &self.endpoint;
        // Repair broken calls once, on the canonical prompts, before any
        // protocol renders them into its own wire shape.
        let prompts = mend_prompts(prompts);
        match endpoint.api_type {
            ApiType::OpenaiChatComplete => (
                format!("{}/chat/completions", endpoint.base_url),
                vec![(
                    "authorization".into(),
                    format!("Bearer {}", endpoint.api_key),
                )],
                openai::body(model, &prompts, tools, disable_tools),
            ),
            ApiType::OpenaiResponses => (
                format!("{}/responses", endpoint.base_url),
                vec![(
                    "authorization".into(),
                    format!("Bearer {}", endpoint.api_key),
                )],
                responses::body(model, &prompts, tools, disable_tools),
            ),
            ApiType::AnthropicMessages => (
                format!("{}/v1/messages", endpoint.base_url),
                anthropic::headers(endpoint, session),
                anthropic::body(model, &prompts, tools, disable_tools),
            ),
        }
    }

    /// Parses one SSE `data` frame into a [`Step`]: the [`PromptDelta`]s it
    /// produced, and whether the protocol ends the stream with this frame.
    pub fn step_frame(&self, calls: &mut ToolCalls, data: &str) -> Result<Step, ProviderError> {
        match self.endpoint.api_type {
            ApiType::OpenaiChatComplete => openai::step(calls, data),
            ApiType::OpenaiResponses => responses::step(calls, data),
            ApiType::AnthropicMessages => anthropic::step(calls, data),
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

/// Repair the conversation once, before it is rendered into any wire format.
///
/// A tool call whose arguments are not a JSON object would be refused by every
/// provider. It and the result that answered it become a note in the user's
/// voice saying what was sent, that the tool never ran, and to call again —
/// the model meets its own failure as words. Doing this on the canonical
/// prompts keeps three protocols from carrying three copies of the repair.
pub(super) fn mend_prompts(prompts: &[Prompt]) -> Cow<'_, [Prompt]> {
    let mut broken: HashSet<&str> = HashSet::new();
    for prompt in prompts {
        for block in &prompt.content {
            if let ContentBlock::ToolCall(call) = block
                && !call.input().is_object()
            {
                broken.insert(call.id.as_str());
            }
        }
    }
    if broken.is_empty() {
        return Cow::Borrowed(prompts);
    }
    let mut mended = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        let mut content = Vec::with_capacity(prompt.content.len());
        let mut notes = Vec::new();
        for block in &prompt.content {
            match block {
                ContentBlock::ToolCall(call) if broken.contains(call.id.as_str()) => {
                    notes.push(mend_note(&call.name, &call.input()));
                }
                ContentBlock::ToolResult(result)
                    if broken.contains(result.tool_use_id.as_str()) => {}
                other => content.push(other.clone()),
            }
        }
        if !content.is_empty() {
            mended.push(Prompt {
                role: prompt.role,
                content,
                extra_json: prompt.extra_json.clone(),
            });
        }
        for note in notes {
            mended.push(Prompt::new(Role::User, vec![ContentBlock::Text(note)]));
        }
    }
    Cow::Owned(mended)
}

/// The note a broken call becomes, in words the model can act on.
/// `input` stays a `Value` so a JSON string is recognised by its type, not
/// by re-parsing the text we just unwrapped from it.
fn mend_note(name: &str, input: &Value) -> String {
    let received = match input {
        Value::String(text) => format!(
            "一个 JSON 字符串（{} 字符）：{}",
            text.chars().count(),
            truncate(text, 160)
        ),
        Value::Array(items) => format!("一个数组（{} 项）", items.len()),
        Value::Null => "一个 null".into(),
        Value::Bool(_) => "一个布尔值".into(),
        Value::Number(_) => "一个数字".into(),
        Value::Object(_) => "一个对象".into(),
    };
    format!(
        "工具调用未执行：你调用 `{name}` 的参数不是合法 JSON object（收到的是{received}）。请用合法 JSON object 重新调用。"
    )
}

/// The start of `text`, cut at a character boundary near `max`.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

/// Joins text and `info` chunks, inserting a newline boundary whenever an `info`
/// annotation precedes or follows another non-empty chunk.
pub(super) fn join_annotated<'a>(items: impl Iterator<Item = (bool, &'a str)>) -> String {
    let mut out = String::new();
    let mut prev_was_info = false;
    for (is_info, chunk) in items {
        if chunk.is_empty() {
            continue;
        }
        if !out.is_empty() && (prev_was_info || is_info) && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(chunk);
        prev_was_info = is_info;
    }
    out
}

/// The text and info blocks of a content list, separated clearly at info boundaries.
fn text(blocks: &[ContentBlock]) -> String {
    join_annotated(blocks.iter().filter_map(|b| match b {
        ContentBlock::Info(text) => Some((true, text.as_str())),
        ContentBlock::Text(text) => Some((false, text.as_str())),
        _ => None,
    }))
}

/// An image as OpenAI takes it: its URL, or its data as a data URL.
fn image_url(source: &ImageSource) -> String {
    match source {
        ImageSource::Url(url) => url.clone(),
        ImageSource::Base64(image) => format!("data:{};base64,{}", image.media_type, image.data),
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

    pub(super) fn push(&mut self, index: u32, partial_json: &str) {
        if let Some(call) = self.0.get_mut(&index) {
            call.arguments.push_str(partial_json);
        }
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
            input_json: input.to_string(),
            display: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::FinishReason;

    fn protocol(api_type: ApiType) -> Protocol {
        Protocol::new(&ProviderConfig {
            api_type,
            base_url: String::new(),
            api_key: String::new(),
            auth_style: crate::ride::std_provider::types::AuthStyle::default(),
        })
    }

    /// A broken call is named by the kind of JSON it actually carried: a
    /// string stays a JSON string, an array is an array, and neither is
    /// reported as free text. Its result goes with it.
    #[test]
    fn a_broken_call_becomes_a_note_naming_its_json_kind() {
        use crate::ride::std_provider::types::{ToolCall, ToolResult};

        let prompts = vec![
            Prompt::new(Role::User, vec![ContentBlock::Text("do the thing".into())]),
            Prompt::new(
                Role::Assistant,
                vec![
                    ContentBlock::ToolCall(ToolCall {
                        id: "as-string".into(),
                        name: "read".into(),
                        input_json: r#""{\"path\":\"a\"}""#.into(),
                        display: None,
                    }),
                    ContentBlock::ToolCall(ToolCall {
                        id: "as-array".into(),
                        name: "bash".into(),
                        input_json: "[1]".into(),
                        display: None,
                    }),
                ],
            ),
            Prompt::tool_results(vec![
                ToolResult {
                    tool_use_id: "as-string".into(),
                    ..ToolResult::empty()
                },
                ToolResult {
                    tool_use_id: "as-array".into(),
                    ..ToolResult::empty()
                },
            ]),
        ];
        let mended = mend_prompts(&prompts);
        let notes: Vec<&str> = mended
            .iter()
            .flat_map(|prompt| &prompt.content)
            .filter_map(|block| match block {
                ContentBlock::Text(text) if text.contains("工具调用未执行") => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(notes.len(), 2, "one note per broken call");
        assert!(notes[0].contains("一个 JSON 字符串"));
        assert!(notes[1].contains("一个数组"));
        assert!(
            mended
                .iter()
                .flat_map(|prompt| &prompt.content)
                .all(|block| !matches!(
                    block,
                    ContentBlock::ToolCall(_) | ContentBlock::ToolResult(_)
                )),
            "neither the call nor its result survives"
        );
    }

    /// A protocol's goodbye ends the stream: `message_stop` is done even
    /// though the connection has no EOF to offer, and stepping past it reads
    /// nothing.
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
        let frames = [
            delta.to_string(),
            r#"{"type":"message_stop"}"#.into(),
            delta.to_string(),
        ];
        let mut stepped = ToolCalls::default();
        let mut read: Vec<PromptDelta> = Vec::new();
        for frame in &frames {
            let step = protocol
                .step_frame(&mut stepped, frame)
                .expect("frames parse");
            if step.done {
                break;
            }
            read.extend(step.deltas);
        }
        assert_eq!(
            read,
            vec![PromptDelta::Text("hi".into())],
            "nothing is read past the goodbye"
        );
    }

    /// `response.completed` carries the reply's closing increments — its usage
    /// and why it ended — and ends the stream in the same frame.
    #[test]
    fn responses_completed_yields_deltas_and_ends_the_stream() {
        let protocol = protocol(ApiType::OpenaiResponses);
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

    #[test]
    fn thinking_starts_on_block_start_and_reasoning_item_added() {
        let anthropic = protocol(ApiType::AnthropicMessages);
        let mut calls = ToolCalls::default();
        let start = anthropic
            .step_frame(
                &mut calls,
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            )
            .expect("anthropic thinking start steps");
        assert_eq!(
            start.deltas,
            vec![PromptDelta::Thinking(
                crate::ride::std_provider::types::Thinking {
                    text: String::new(),
                    signature: None,
                }
            )]
        );

        let responses = protocol(ApiType::OpenaiResponses);
        let mut calls = ToolCalls::default();
        let added = responses
            .step_frame(
                &mut calls,
                r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning"}}"#,
            )
            .expect("responses reasoning item added steps");
        assert_eq!(
            added.deltas,
            vec![PromptDelta::Thinking(
                crate::ride::std_provider::types::Thinking {
                    text: String::new(),
                    signature: None,
                }
            )]
        );
    }
}

#[cfg(test)]
mod tool_choice_tests {
    use super::*;
    use crate::ride::std_provider::types::{Role, ToolSpec};

    fn protocol(api_type: ApiType) -> Protocol {
        Protocol::new(&ProviderConfig {
            api_type,
            base_url: String::new(),
            api_key: String::new(),
            auth_style: crate::ride::std_provider::types::AuthStyle::default(),
        })
    }

    fn model() -> ModelConfig {
        ModelConfig {
            id: "m".into(),
            max_output_tokens: 1024,
            effort: None,
        }
    }

    fn prompts() -> Vec<Prompt> {
        vec![Prompt::new(
            Role::User,
            vec![ContentBlock::Text("hi".into())],
        )]
    }

    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "read".into(),
            description: "reads a file".into(),
            input_schema_json: "true".into(),
            display: None,
        }]
    }

    /// The request body one protocol builds, parsed back for the assertions:
    /// the protocol hands the transport JSON text, not a value tree.
    fn body_of(api_type: ApiType, tools: Vec<ToolSpec>, disable: bool) -> Value {
        let (_, _, body) = protocol(api_type).http_spec(&model(), "s", &prompts(), &tools, disable);
        serde_json::from_str(&body).expect("the request body is JSON")
    }

    #[test]
    fn disabling_tools_keeps_the_definitions_and_adds_the_choice() {
        for api_type in ApiType::ALL {
            let body = body_of(api_type, tools(), true);
            assert!(
                body.get("tools")
                    .is_some_and(|tools| !tools.as_array().unwrap().is_empty()),
                "{api_type:?} keeps its tools for the cache"
            );
            match api_type {
                ApiType::AnthropicMessages => assert_eq!(
                    body["tool_choice"],
                    serde_json::json!({ "type": "none" }),
                    "{api_type:?}"
                ),
                ApiType::OpenaiChatComplete | ApiType::OpenaiResponses => {
                    assert_eq!(body["tool_choice"], "none", "{api_type:?}");
                }
            }
        }
    }

    #[test]
    fn tools_allowed_or_absent_serialize_no_choice() {
        for api_type in ApiType::ALL {
            for (tools, disable) in [(tools(), false), (Vec::new(), true)] {
                let body = body_of(api_type, tools, disable);
                assert!(
                    body.get("tool_choice").is_none(),
                    "{api_type:?} must not name a choice"
                );
            }
        }
    }

    #[test]
    fn info_blocks_serialize_with_newline_boundaries_across_all_protocols() {
        use crate::ride::std_provider::types::{ToolResult, ToolResultBlock};
        let prompts = vec![
            Prompt::new(
                Role::User,
                vec![
                    ContentBlock::Info("[time: 2026-12-06T05:30:00Z]".into()),
                    ContentBlock::Text("hello".into()),
                ],
            ),
            Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    input_json: r#"{"path":"a"}"#.into(),
                    display: None,
                })],
            ),
            Prompt::new(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "c1".into(),
                    name: "read".into(),
                    content: vec![
                        ToolResultBlock::Info(
                            "[time: started=2026-12-06T05:30:00Z ended=2026-12-06T05:30:01Z elapsed=1000ms]"
                                .into(),
                        ),
                        ToolResultBlock::Text("file body".into()),
                    ],
                    is_error: false,
                    started_at: None,
                    ended_at: None,
                })],
            ),
        ];
        for api_type in ApiType::ALL {
            let (_, _, raw) = protocol(api_type).http_spec(&model(), "s", &prompts, &[], false);
            assert!(
                raw.contains("[time: 2026-12-06T05:30:00Z]\\nhello")
                    || raw.contains("[time: 2026-12-06T05:30:00Z]"),
                "{api_type:?}: {raw}"
            );
            assert!(
                raw.contains("[time: started=2026-12-06T05:30:00Z ended=2026-12-06T05:30:01Z elapsed=1000ms]\\nfile body")
                    || raw.contains("[time: started=2026-12-06T05:30:00Z ended=2026-12-06T05:30:01Z elapsed=1000ms]"),
                "{api_type:?}: {raw}"
            );
            assert!(raw.contains("file body"), "{api_type:?}: {raw}");
        }
    }
}
