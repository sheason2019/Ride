//! The modules a [`Kernel`] collects and runs an agent over: what streams a
//! model's reply ([`ProviderModule`]), what the model can call ([`Tool`]),
//! what a run is configured from ([`ConfigModule`]), what hooks into the
//! agent's lifecycle ([`Module`]), and the engine that drives it
//! ([`EngineModule`]).

use crate::entry::Entry;
use crate::error::AgentError;
use crate::event::{Change, Event};
use crate::types::{
    ContentBlock, ImageSource, ModelConfig, Prompt, PromptDelta, Role, Tool as ToolSpec,
};
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde_json::Value;
use std::error::Error;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::broadcast;

/// What a tool call answers: what the model reads, or the failure whose
/// message it reads instead.
pub type Answer = Result<Vec<ContentBlock>, Box<dyn Error + Send + Sync>>;

/// What the model can call.
pub trait Tool: Send + Sync {
    /// The tool as the model sees it.
    fn spec(&self) -> ToolSpec;

    /// Runs the call `id`.
    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer>;
}

/// Streams a model's reply to a conversation under the offered tools.
pub trait ProviderModule: Send + Sync + 'static {
    fn stream(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: Vec<Prompt>,
        tools: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn Error + Send + Sync>>>;
}

/// Reads the image a request's `url` names, for the model to see it. The
/// history keeps a reference; the bytes are read only as a request goes out.
pub type ResolveImage =
    Arc<dyn Fn(String) -> BoxFuture<'static, Option<ImageSource>> + Send + Sync>;

/// Names the file an image a request's `url` is kept in, for the model to
/// point a tool at: the path on the machine the tools run on, or `None` for
/// a handle this keeper does not know.
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// How an agent folds its history when it outgrows the context window.
pub struct CompactionConfig {
    /// The request the summary answers.
    pub instructions: String,
    /// The model's context window, in tokens. Once a request, with room left
    /// for an answer, fills it, the history is compacted. Without one, the
    /// history is compacted only when asked, and one that outgrows the window
    /// fails.
    pub context_window: Option<u32>,
}

/// What a run runs with, from its start to its end.
pub struct AgentConfig<M> {
    pub provider: Arc<dyn ProviderModule>,
    pub model: ModelConfig,
    /// Who this run is, as a UUID: the agent's id, or a narrator's. Sent with
    /// every request as its session, so a gateway that routes by one routes
    /// by the conversation.
    pub session: String,
    pub system_prompt: Option<String>,
    pub tools: Vec<Box<dyn Tool>>,
    pub compaction: CompactionConfig,
    /// What the model reads of an entry; `None` for one it never reads.
    pub render: fn(&Entry<M>) -> Option<Prompt>,
    /// Reads what an image a request carries names, for the model: a handle it
    /// resolves becomes the bytes it names, and one it leaves (`None`) goes as
    /// it is. Without one, every image goes as it is.
    pub resolve_image: Option<ResolveImage>,
    /// Where an image a model cannot see is kept, for the model: a handle it
    /// places becomes a path the model can hand to a tool that looks at
    /// images for it. One of this and [`Self::resolve_image`] is set: a model
    /// either sees images, or is told where they are.
    pub place_image: Option<PlaceImage>,
    /// Optional reference keeping per-run module orchestrators alive for the
    /// duration of the run.
    pub runtime_guard: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl<M> AgentConfig<M> {
    /// The prompts a request sends: the system prompt, then the history.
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

/// Supplies the [`AgentConfig`] each run starts on.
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

/// Hooks into an agent's lifecycle as the [`Kernel`] boots and runs it:
/// populates or inspects the initial history on boot, records each history
/// change before it takes effect, and hears every event in order.
pub trait Module<M>: Send + 'static {
    /// Runs once as the kernel boots, before recovery and the run loop start.
    fn on_boot<'a>(&'a mut self, seed: &'a mut Vec<Entry<M>>) -> BoxFuture<'a, Result<(), String>> {
        let _ = seed;
        Box::pin(async { Ok(()) })
    }

    /// Runs before a history change takes effect; returning `Err` leaves the
    /// change unmade.
    fn on_change<'a>(&'a mut self, change: Change<'a, M>) -> BoxFuture<'a, Result<(), String>> {
        let _ = change;
        Box::pin(async { Ok(()) })
    }

    /// Runs synchronously in the agent's task as each event happens.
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

/// The engine that drives an agent over the modules registered in a [`Kernel`].
pub trait EngineModule<M>: Send + 'static {
    type Handle: Clone + Send + Sync + 'static;

    fn boot(
        self,
        seed: Vec<Entry<M>>,
        config: Box<dyn ConfigModule<M>>,
        module: Box<dyn Module<M>>,
    ) -> BoxFuture<'static, Result<Self::Handle, AgentError>>;
}

/// Collects and registers the modules an agent runs over, then boots the
/// engine with them.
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
    /// Registers the module that configures each run.
    pub fn with_config(mut self, config: impl ConfigModule<M>) -> Self {
        self.config = Some(Box::new(config));
        self
    }

    /// Registers a lifecycle [`Module`] (persistence, live draft streaming,
    /// event broadcasting, metrics, etc.). Modules run in registration order.
    pub fn with_module(mut self, module: impl Module<M>) -> Self {
        self.modules.push(Box::new(module));
        self
    }

    /// Binds the execution engine that drives the agent.
    pub fn with_engine<Next: EngineModule<M>>(self, engine: Next) -> Kernel<M, Next> {
        Kernel {
            config: self.config,
            modules: self.modules,
            engine,
        }
    }
}

impl<M: Send + Sync + 'static, E: EngineModule<M>> Kernel<M, E> {
    /// Runs every module's [`Module::on_boot`] over the seed, then boots the
    /// engine.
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
