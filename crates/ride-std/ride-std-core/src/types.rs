//! Conversation, streaming delta, tool schema, and provider configuration
//! models, plus the wire shapes that cross a module boundary: a tool call's
//! streamed output and the bus error record.
//!
//! Everything here is plain `serde` data with no host capability, no state,
//! and no clock behind it — the vocabulary any module may carry across a
//! channel or a WIT boundary without dragging the rest of `ride-std` along.

use chrono::{DateTime, Utc};
use schemars::schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    Url { url: String },
    Base64 { media_type: String, data: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    Image { source: ImageSource },
    Thinking(Thinking),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thinking {
    pub text: String,
    pub signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
    /// Presentation hints stamped from the tool's schema before the call is
    /// written into the document, so a card still renders after its bundle is
    /// uninstalled. Legacy records simply carry `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ToolDisplayMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub name: String,
    pub content: Vec<ContentBlock>,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn counted(count: Option<u32>) -> Option<u32> {
        count.filter(|count| *count > 0)
    }

    pub fn reports_a_count(&self) -> bool {
        [
            self.input_tokens,
            self.output_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ]
        .into_iter()
        .flatten()
        .any(|count| count > 0)
    }

    pub fn merge(&mut self, newer: Usage) {
        let take = |kept: &mut Option<u32>, newer: Option<u32>| {
            if let Some(count) = Self::counted(newer) {
                *kept = Some(count);
            }
        };
        let take_cache = |kept: &mut Option<u32>, newer: Option<u32>| {
            if newer.is_some() {
                *kept = newer;
            }
        };
        take(&mut self.input_tokens, newer.input_tokens);
        take(&mut self.output_tokens, newer.output_tokens);
        take_cache(&mut self.cache_read_tokens, newer.cache_read_tokens);
        take_cache(&mut self.cache_write_tokens, newer.cache_write_tokens);
    }

    pub fn prompt_tokens(&self) -> Option<u32> {
        let counts = [
            self.input_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ];
        counts.into_iter().flatten().reduce(|a, b| a + b)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
    Other(String),
}

/// Flat metadata a prompt carries alongside its content: where it came from,
/// when it was sent, and any channel-specific context. Kept as ordered JSON so
/// two ends agree byte-for-byte on what the model is told about a message.
pub type Extra = std::collections::BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub role: Role,
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    ToolResult,
}

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content,
            extra: Extra::new(),
        }
    }

    pub fn with_extra(role: Role, content: Vec<ContentBlock>, extra: Extra) -> Self {
        Self {
            role,
            content,
            extra,
        }
    }

    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        let content = results.into_iter().map(ContentBlock::ToolResult).collect();
        Self::new(Role::ToolResult, content)
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelta {
    Text(String),
    Thinking(Thinking),
    ToolCallStart(ToolCallStart),
    ToolCallArgument(ToolCallArgument),
    ToolCallStop(ToolCall),
    Usage(Usage),
    Finish(FinishReason),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallStart {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallArgument {
    pub id: String,
    pub partial_json: String,
}

impl PromptDelta {
    pub fn fold_into(self, answer: &mut Vec<ContentBlock>) {
        match self {
            Self::Text(more) => match answer.last_mut() {
                Some(ContentBlock::Text { text }) => text.push_str(&more),
                _ => answer.push(ContentBlock::Text { text: more }),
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

/// How a screen draws one tool call. The producer of the tool owns this; the
/// shells only render it, so no client has to guess a verb from a tool name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDisplayStyle {
    #[default]
    Code,
    Prose,
    Path,
}

/// Structured presentation hints carried with a tool's schema. Every field is
/// optional so a tool that declares none renders as it always did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDisplayMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
    #[serde(default)]
    pub style: ToolDisplayStyle,
    #[serde(default)]
    pub tail_preview: bool,
    /// Argument key whose value is the card's one-line summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_key: Option<String>,
    /// Argument key whose value is shown as the card's location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub input_schema: Schema,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ToolDisplayMeta>,
}

pub type Tool = ToolSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl Effort {
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::XHigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub id: String,
    pub max_output_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ApiType {
    #[serde(rename = "openai_chat_complete")]
    #[default]
    OpenAiChatComplete,
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

impl ApiType {
    pub const ALL: [Self; 3] = [
        Self::OpenAiChatComplete,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAiChatComplete => "openai_chat_complete",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(rename = "apiType")]
    pub api_type: ApiType,
    pub base_url: String,
    pub api_key: String,
    #[serde(
        rename = "authHeader",
        default,
        skip_serializing_if = "AuthStyle::is_default"
    )]
    pub auth_style: AuthStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthStyle {
    #[default]
    #[serde(rename = "x_api_key")]
    XApiKey,
    #[serde(rename = "bearer")]
    Bearer,
}

impl AuthStyle {
    pub fn is_default(&self) -> bool {
        *self == Self::XApiKey
    }
}

/// What a call streams while it runs: which of its output pipes the chunk
/// came from. Never reaches the model; a watcher may render it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutputDelta {
    Stdout(String),
    Stderr(String),
}

/// Who a tool call runs for: the agent that made it, and what its model takes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub agent_id: String,
    pub vision: bool,
    #[serde(default)]
    pub subagent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<std::path::PathBuf>,
}

/// What a call streams: its output as it runs, then its answer.
pub enum ToolEvent {
    OutputDelta(ToolOutputDelta),
    Done(Result<Vec<ContentBlock>, Box<dyn std::error::Error + Send + Sync>>),
}

/// The bus error record, as wire data.
///
/// `ride-kernel` and every wasm module hold a WIT-generated copy of this
/// record (`ride:kernel/types@0.1.0.bus-error`) — those are the ABI types and
/// stay where their bindings are. This is the same shape as plain data, so a
/// channel envelope can carry an error across modules without importing any
/// bindings at all; the JSON is identical to what the WIT record serializes.
///
/// Only the two constructors a channel needs are here, and that is the point:
/// a module that builds a refusal for its own WIT boundary has the generated
/// `BusError` in hand and uses that one. Carrying a second, growing set of
/// conveniences here — a `not_found`, a `trapped`, a status setter — would
/// make this a copy of the WIT record's own impl, drifting from it one method
/// at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

// ---- Extension-point frames ----
//
// These are the plain-data contracts between the core host and the zero-
// permission optional bundles. Each is a request/answer pair over one of the
// `ride-std::ext::*` channels, so an optional bundle can extend the prompt,
// the tool catalog, or the config without importing the workspace's types.

/// One section an extension contributes to an agent's instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionSection {
    pub id: String,
    pub priority: i32,
    pub content: String,
}

/// All instruction sections for one turn. `(priority, id)` is the host's
/// deterministic order, so two extensions cannot race for a position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstructionFrame {
    pub agent_id: String,
    pub subagent: bool,
    #[serde(default)]
    pub sections: Vec<InstructionSection>,
}

/// The catalog frame an extension sees. A bundle decides which of its tools to
/// expose from the turn's context — a subagent gets `report`, a seeing model
/// gets image tools, a machine-bound turn gets `cwd` — so the context travels
/// with the specs rather than being inferred from tool names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCatalogFrame {
    pub agent_id: String,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub subagent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub specs: Vec<ToolSpec>,
}

/// One turn's model choice, as the turn-prepare chain carries it. Listeners
/// patch the model, effort or system prompt before the turn asks for a stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnPrepareFrame {
    pub agent_id: String,
    #[serde(default)]
    pub subagent: bool,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub system_prompt: String,
}

/// Extra facts a compaction should keep, gathered from extensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionFactsFrame {
    pub agent_id: String,
    #[serde(default)]
    pub entries: Vec<Prompt>,
    #[serde(default)]
    pub facts: Vec<String>,
}

/// A controlled read/write of one agent's Loro `extensions.<namespace>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ExtStateRequest {
    Get {
        agent_id: String,
        namespace: String,
    },
    Set {
        agent_id: String,
        namespace: String,
        value: Value,
    },
    Delete {
        agent_id: String,
        namespace: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtStateResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// A controlled read/patch of one namespace in `config.extensions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ExtConfigRequest {
    Get { namespace: String },
    Patch { namespace: String, value: Value },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtConfigResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// The operations a zero-permission bundle may ask the core to perform on an
/// agent. It never touches the document or the filesystem itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentOpsRequest {
    CreateSubAgent {
        parent_id: String,
        name: Option<String>,
        /// Model id for a newly created child; `None` inherits the parent's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    ListDescendants {
        agent_id: String,
    },
    ReadHistoryPage {
        agent_id: String,
        before: Option<String>,
        limit: usize,
    },
    ReadRecord {
        agent_id: String,
        id: String,
    },
    SearchHistory {
        agent_id: String,
        query: String,
        limit: usize,
    },
    PostToAgent {
        agent_id: String,
        content: Vec<ContentBlock>,
        extra: Extra,
        notification: bool,
    },
    WatchSubAgentFinish {
        agent_id: String,
        item_id: String,
        sink_channel: String,
    },
    MediaRoot {
        agent_id: String,
    },
    MediaStore {
        agent_id: String,
        relative: String,
        bytes: Vec<u8>,
    },
    AgentProfileGet {
        agent_id: String,
    },
    AgentProfileSet {
        agent_id: String,
        profile: Value,
        /// An optional image data URL to store as this agent's avatar before
        /// the profile is written. The core owns the media directory, so the
        /// guest never touches a file itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar_image: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentOpsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// An HTTP request an optional bundle serves under `/api/ext/<module>/...`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtHttpRequest {
    pub module: String,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtHttpResponse {
    pub status: u16,
    /// Set by the extension that claimed the route. A frame that passed it
    /// along must leave this false so the next bundle can try.
    #[serde(default)]
    pub handled: bool,
    /// The media type of `body`. Empty means `application/json`.
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub body: Vec<u8>,
}

/// One inbox entry offered to extensions before the workspace takes it in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptIngestFrame {
    pub agent_id: String,
    pub entry_id: String,
    pub content_json: String,
    pub extra_json: String,
    /// An extension that refuses the turn sets this false; the workspace then
    /// drops the inbox entry rather than handing it to the agent.
    #[serde(default = "yes")]
    pub accepted: bool,
}

fn yes() -> bool {
    true
}

/// The config an extension validator sees, and the problems it found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigValidateFrame {
    #[serde(default)]
    pub extensions: std::collections::BTreeMap<String, Value>,
    #[serde(default)]
    pub issues: Vec<String>,
}

impl BusError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }
}
