//! Core conversation, entry, event, error, and module contracts shared across
//! the Ride standard library (`ai`, `agent`, `runtime`, and `daemon`).

use chrono::{DateTime, Utc};
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use schemars::schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::error::Error;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::broadcast;
use uuid::Uuid;

pub const PROTOCOL_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleTargets {
    #[serde(default)]
    pub kernel: Vec<String>,
    #[serde(default)]
    pub client: Vec<String>,
    #[serde(default)]
    pub ratatui: Vec<String>,
    #[serde(default)]
    pub flutter: Vec<String>,
}

impl Default for BundleTargets {
    fn default() -> Self {
        Self {
            kernel: Vec::new(),
            client: Vec::new(),
            ratatui: Vec::new(),
            flutter: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub name: String,
    pub version: String,
    pub protocol: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub targets: BundleTargets,
}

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub role: Role,
    pub content: Vec<ContentBlock>,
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
        Self { role, content }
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub input_schema: Schema,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiType {
    #[serde(rename = "openai_chat_complete")]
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

impl Default for ApiType {
    fn default() -> Self {
        Self::OpenAiChatComplete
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

// ---- Entries ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry<M> {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub body: Body,
    pub meta: Option<M>,
    pub usage: Option<Usage>,
    pub state: EntryState,
    pub thinking_started_at: Option<DateTime<Utc>>,
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

impl<M> Entry<M> {
    pub fn new(body: Body, meta: Option<M>) -> Self {
        Self {
            id: Uuid::now_v7(),
            at: Utc::now(),
            body,
            meta,
            usage: None,
            state: EntryState::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    pub fn read(&self) -> bool {
        match &self.body {
            Body::Provider(prompt) => !prompt.content.is_empty(),
            Body::Compaction(_) => self.state == EntryState::Done,
            Body::Control(control) => !control.content.is_empty(),
            Body::Notice(_) => false,
        }
    }

    pub fn compacts(&self) -> bool {
        matches!(self.body, Body::Compaction(_)) && self.state == EntryState::Done
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    #[default]
    Done,
    Writing,
    Cut,
}

pub fn context<M>(entries: &[Entry<M>]) -> Option<Usage> {
    entries
        .iter()
        .rev()
        .take_while(|entry| !entry.compacts())
        .filter(|entry| matches!(entry.body, Body::Provider(_)))
        .find_map(|entry| entry.usage)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Provider(Prompt),
    Compaction(Compaction),
    Control(Control),
    Notice(Notice),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Control {
    pub action: ControlAction,
    pub content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    StoryStart,
    StoryContinue,
    StoryAdvance,
    ScriptUpdated,
}

impl ControlAction {
    pub fn name(self) -> &'static str {
        match self {
            Self::StoryStart => "story_start",
            Self::StoryContinue => "story_continue",
            Self::StoryAdvance => "story_advance",
            Self::ScriptUpdated => "script_updated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub content: Vec<ContentBlock>,
}

impl Compaction {
    pub fn of(mut answer: Vec<ContentBlock>) -> Self {
        answer.retain(
            |block| matches!(block, ContentBlock::Text { text } if !text.trim().is_empty()),
        );
        Self { content: answer }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum Notice {
    Interrupted,
    Failed { message: String },
}

pub fn render<M>(entry: &Entry<M>) -> Option<Prompt> {
    if !entry.read() {
        return None;
    }
    match &entry.body {
        Body::Provider(prompt) => Some(prompt.clone()),
        Body::Compaction(Compaction { content }) => Some(Prompt::new(Role::User, content.clone())),
        Body::Control(Control { content, .. }) => Some(Prompt::new(Role::User, content.clone())),
        Body::Notice(_) => None,
    }
}

// ---- Errors & Events ----

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("a loop is in flight")]
    Busy,
    #[error("the agent is closed")]
    Closed,
    #[error(transparent)]
    Provider(Box<dyn Error + Send + Sync>),
    #[error("the compaction summary came back empty")]
    EmptySummary,
    #[error("the history owes no tool result")]
    NothingOwed,
    #[error("{0}")]
    Unconfigured(String),
    #[error("the store could not keep a change: {0}")]
    Unrecorded(String),
    #[error("the loop panicked")]
    Panicked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

impl Status {
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }

    pub fn stopped(&self) -> bool {
        matches!(self, Status::Interrupted | Status::Failed(_))
    }
}

pub struct View<'a, M> {
    pub history: &'a [Entry<M>],
    pub writing: Option<&'a Entry<M>>,
    pub queue: &'a VecDeque<Queued<M>>,
    pub status: &'a Status,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Ask<M> {
    Prompt(Vec<ContentBlock>, Option<M>),
    Control(Control),
    Compaction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued<M> {
    pub id: Uuid,
    pub ask: Ask<M>,
    pub from_inbox: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Event {
    TookIn(Uuid),
    Delta(PromptDelta),
    Recorded,
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    Status(Status),
    Context(Option<Usage>),
}

pub enum Change<'a, M> {
    Appended {
        entry: &'a Entry<M>,
        after: Option<Uuid>,
    },
    Rewritten(&'a Entry<M>),
}

impl<M> Clone for Change<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Change<'_, M> {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeRecord<M> {
    Appended {
        entry: Entry<M>,
        after: Option<Uuid>,
    },
    Rewritten {
        entry: Entry<M>,
    },
}

impl<M: Clone> From<Change<'_, M>> for ChangeRecord<M> {
    fn from(change: Change<'_, M>) -> Self {
        match change {
            Change::Appended { entry, after } => Self::Appended {
                entry: entry.clone(),
                after,
            },
            Change::Rewritten(entry) => Self::Rewritten {
                entry: entry.clone(),
            },
        }
    }
}

impl<M> ChangeRecord<M> {
    pub fn as_change(&self) -> Change<'_, M> {
        match self {
            Self::Appended { entry, after } => Change::Appended {
                entry,
                after: *after,
            },
            Self::Rewritten { entry } => Change::Rewritten(entry),
        }
    }
}

// ---- Modules ----

pub type Answer = Result<Vec<ContentBlock>, Box<dyn Error + Send + Sync>>;

pub trait AgentTool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer>;
}

pub trait ProviderModule: Send + Sync + 'static {
    fn stream(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: Vec<Prompt>,
        tools: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn Error + Send + Sync>>>;
}

pub type ResolveImage =
    Arc<dyn Fn(String) -> BoxFuture<'static, Option<ImageSource>> + Send + Sync>;
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

pub struct CompactionConfig {
    pub instructions: String,
    pub context_window: Option<u32>,
}

pub struct AgentConfig<M> {
    pub provider: Arc<dyn ProviderModule>,
    pub model: ModelConfig,
    pub session: String,
    pub system_prompt: Option<String>,
    pub tools: Vec<Box<dyn AgentTool>>,
    pub compaction: CompactionConfig,
    pub render: fn(&Entry<M>) -> Option<Prompt>,
    pub resolve_image: Option<ResolveImage>,
    pub place_image: Option<PlaceImage>,
    pub runtime_guard: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl<M> AgentConfig<M> {
    pub fn request(&self, history: &[Entry<M>]) -> Vec<Prompt> {
        let system = self.system_prompt.iter().map(|text| {
            Prompt::new(
                Role::System,
                vec![ContentBlock::Text { text: text.clone() }],
            )
        });
        system
            .chain(history.iter().filter_map(self.render))
            .collect()
    }
}

pub trait ConfigModule<M>: Send + Sync + 'static {
    fn configure(&self) -> BoxFuture<'static, Result<Arc<AgentConfig<M>>, String>>;
}

impl<M, C, F> ConfigModule<M> for C
where
    M: 'static,
    C: Fn() -> F + Send + Sync + 'static,
    F: Future<Output = Result<Arc<AgentConfig<M>>, String>> + Send + 'static,
{
    fn configure(&self) -> BoxFuture<'static, Result<Arc<AgentConfig<M>>, String>> {
        (self)().boxed()
    }
}

pub trait Module<M>: Send + 'static {
    fn on_boot<'a>(&'a mut self, seed: &'a mut Vec<Entry<M>>) -> BoxFuture<'a, Result<(), String>> {
        let _ = seed;
        Box::pin(async { Ok(()) })
    }

    fn on_change<'a>(&'a mut self, change: Change<'a, M>) -> BoxFuture<'a, Result<(), String>> {
        let _ = change;
        Box::pin(async { Ok(()) })
    }

    fn on_event(&mut self, event: &Event) {
        let _ = event;
    }
}

impl<M: Sync> Module<M> for () {}

impl<M: Sync> Module<M> for broadcast::Sender<Event> {
    fn on_event(&mut self, event: &Event) {
        let _ = self.send(event.clone());
    }
}

impl<M: Send + Sync + 'static> Module<M> for Vec<Box<dyn Module<M>>> {
    fn on_boot<'a>(&'a mut self, seed: &'a mut Vec<Entry<M>>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            for module in self.iter_mut() {
                module.on_boot(seed).await?;
            }
            Ok(())
        })
    }

    fn on_change<'a>(&'a mut self, change: Change<'a, M>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            for module in self.iter_mut() {
                module.on_change(change).await?;
            }
            Ok(())
        })
    }

    fn on_event(&mut self, event: &Event) {
        for module in self.iter_mut() {
            module.on_event(event);
        }
    }
}

pub trait EngineModule<M>: Send + 'static {
    type Handle: Clone + Send + Sync + 'static;

    fn boot(
        self,
        seed: Vec<Entry<M>>,
        config: Box<dyn ConfigModule<M>>,
        module: Box<dyn Module<M>>,
    ) -> BoxFuture<'static, Result<Self::Handle, AgentError>>;
}

pub struct Kernel<M, E = ()> {
    config: Option<Box<dyn ConfigModule<M>>>,
    modules: Vec<Box<dyn Module<M>>>,
    engine: E,
}

impl<M> Default for Kernel<M, ()> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> Kernel<M, ()> {
    pub fn new() -> Self {
        Self {
            config: None,
            modules: Vec::new(),
            engine: (),
        }
    }
}

impl<M, E> Kernel<M, E> {
    pub fn with_config(mut self, config: impl ConfigModule<M>) -> Self {
        self.config = Some(Box::new(config));
        self
    }

    pub fn with_module(mut self, module: impl Module<M>) -> Self {
        self.modules.push(Box::new(module));
        self
    }

    pub fn with_engine<Next: EngineModule<M>>(self, engine: Next) -> Kernel<M, Next> {
        Kernel {
            config: self.config,
            modules: self.modules,
            engine,
        }
    }
}

impl<M: Send + Sync + 'static, E: EngineModule<M>> Kernel<M, E> {
    pub async fn start(mut self) -> Result<E::Handle, AgentError> {
        let config = self
            .config
            .ok_or_else(|| AgentError::Unconfigured("missing config module".into()))?;
        let mut seed = Vec::new();
        self.modules
            .on_boot(&mut seed)
            .await
            .map_err(AgentError::Unrecorded)?;
        let module: Box<dyn Module<M>> = match self.modules.len() {
            0 => Box::new(()),
            1 => self.modules.pop().expect("one module"),
            _ => Box::new(self.modules),
        };
        self.engine.boot(seed, config, module).await
    }
}
