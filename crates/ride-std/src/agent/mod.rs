//! Stateful agent execution engine (`Agent`, `Engine`, `Kernel`) and its
//! history, event, error, and lifecycle module contracts.

mod agent;
pub(crate) mod entry;

pub use agent::{Agent, Engine};

use crate::ai::{
    ContentBlock, ImageSource, ModelConfig, Prompt, PromptDelta, Role, ToolSpec, Usage,
};
use chrono::{DateTime, Utc};
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::error::Error;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::broadcast;
use uuid::Uuid;

// ---- Entries ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry<M> {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub body: Body,
    pub meta: Option<M>,
    pub usage: Option<Usage>,
    pub state: State,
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
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    pub fn read(&self) -> bool {
        match &self.body {
            Body::Provider(prompt) => !prompt.content.is_empty(),
            Body::Compaction(_) => self.state == State::Done,
            Body::Control(control) => !control.content.is_empty(),
            Body::Notice(_) => false,
        }
    }

    pub fn compacts(&self) -> bool {
        matches!(self.body, Body::Compaction(_)) && self.state == State::Done
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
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

pub trait Tool: Send + Sync {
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
    pub tools: Vec<Box<dyn Tool>>,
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
