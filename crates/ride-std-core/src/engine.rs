//! The conversation's entries, and the recovery helpers over a chain of
//! them — the shared shape every module of the split reads an agent's
//! history through.
//!
//! An entry is one row of an agent's history: what was said (`body`), who
//! sent it (`meta`), how far it got (`state`), and the accounting the
//! provider reported for it. The wire JSON is the serde of these types;
//! the module that owns the store keeps the rows, and every other module
//! names and reads them through here.

use crate::types::{ContentBlock, Prompt, Role, ToolResult, Usage};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use uuid::Uuid;

/// How far an entry got: whole, still being written, or cut before it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    /// Still being written: its content is the document's `draft` until the
    /// record is settled whole.
    Writing,
    /// Stopped before it was written whole. A summary cut short replaces
    /// nothing.
    Cut,
}

/// Who a prompt is from, and when it was sent. The door a prompt comes in by
/// decides it; how the model reads it is spelled where the history lives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SenderInfo {
    pub from: Sender,
    pub sent_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Sender {
    /// A person at the client that declared this `connect_id`, on the
    /// machine the URL names: where the sender sits, as a call reaches it.
    Client { connect_id: String, machine: String },
    /// Another agent, by name.
    Agent { name: String },
    /// A sub-agent's report on the task it was given: its name and what it
    /// has to say.
    Report { name: String },
    /// A caller that declared no `connect_id`.
    Anonymous,
    /// A message that came in over an external source's channel: the channel
    /// it arrived by, the conversation to reply into, who sent it, and the
    /// source's tips on how to reply.
    Channel {
        channel: String,
        conversation: String,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tips: Option<String>,
    },
}

impl SenderInfo {
    /// A prompt from `from`, sent now.
    pub fn now(from: Sender) -> Self {
        Self {
            from,
            sent_at: Utc::now(),
        }
    }
}

/// One row of an agent's history.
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
            Body::Notice(_) => false,
        }
    }

    /// A compaction written whole: the row that replaces the history before
    /// it, and the one a summary never reads past.
    pub fn compacts(&self) -> bool {
        matches!(self.body, Body::Compaction(_)) && self.state == State::Done
    }
}

/// What an entry holds: a prompt the provider is sent, a compaction cut the
/// history, or a notice the agent never reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Provider(Prompt),
    Compaction(Compaction),
    Notice(Notice),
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

/// The usage the context window counts from a chain of entries: the last
/// provider count before a summary.
pub fn context<M>(entries: &[Entry<M>]) -> Option<Usage> {
    entries
        .iter()
        .rev()
        .take_while(|entry| !entry.compacts())
        .filter(|entry| matches!(entry.body, Body::Provider(_)))
        .find_map(|entry| entry.usage)
}

/// The prompt the provider is sent for `entry`, when the model reads it.
pub fn render<M>(entry: &Entry<M>) -> Option<Prompt> {
    if !entry.read() {
        return None;
    }
    match &entry.body {
        Body::Provider(prompt) => Some(prompt.clone()),
        Body::Compaction(Compaction { content }) => Some(Prompt::new(Role::User, content.clone())),
        Body::Notice(_) => None,
    }
}

/// Where an agent stands between turns.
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

/// A turn asked of an agent, as it queues.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Ask<M> {
    Prompt(Vec<ContentBlock>, Option<M>),
    Compaction,
    /// Resumes an interrupted turn after a daemon restart, over the history a
    /// boot repaired: the run the document was cut off in goes on where it
    /// stopped.
    Resume,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued<M> {
    pub id: Uuid,
    pub ask: Ask<M>,
    pub from_inbox: bool,
    /// A notice about work done elsewhere: it queues like any turn but never
    /// wakes an agent the user stopped.
    #[serde(default)]
    pub notification: bool,
}

/// What a run tells the world as it goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Event {
    TookIn(Uuid),
    Delta(crate::types::PromptDelta),
    Recorded,
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    Status(Status),
    Context(Option<Usage>),
    /// The agent module tore down with the process: the live run ended, and
    /// the document keeps saying whatever it said as it stood.
    Detached,
}

/// How a conversation's agent boots over the history on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootMode {
    /// A reader or hot-swap rebuild: leave any writing record untouched.
    ReadOnly,
    /// Cut off without resuming, and why: a document that was not busy says
    /// nothing, and one the breaker stopped says what stopped it, so a
    /// person reads the reason where the turn ended.
    Settle { reason: Option<String> },
    /// Repair interrupted records and report what action should resume.
    Recover { was_compacting: bool },
}

/// What `recover_on_boot` tells the workspace to schedule after repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    ResumeAnswering,
    ResumeCompacting,
}

/// A change to the history, as it happens: appended after a row, or a row
/// rewritten in place.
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

/// A change to the history, owned: what a store is asked to keep.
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

/// How an agent's run can fail.
#[derive(Debug)]
pub enum AgentError {
    #[allow(dead_code, reason = "carried by every variant, some unused yet")]
    Busy,
    Closed,
    Provider(Box<dyn std::error::Error + Send + Sync>),
    EmptySummary,
    NothingOwed,
    Unconfigured(String),
    Unrecorded(String),
    Panicked,
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentError::Busy => write!(f, "a loop is in flight"),
            AgentError::Closed => write!(f, "the agent is closed"),
            AgentError::Provider(error) => write!(f, "{error}"),
            AgentError::EmptySummary => write!(f, "the compaction summary came back empty"),
            AgentError::NothingOwed => write!(f, "the history owes no tool result"),
            AgentError::Unconfigured(what) => write!(f, "{what}"),
            AgentError::Unrecorded(what) => {
                write!(f, "the store could not keep a change: {what}")
            }
            AgentError::Panicked => write!(f, "the loop panicked"),
        }
    }
}

impl std::error::Error for AgentError {}

// ---- Recovery helpers over a chain of entries ----

/// Whether `history` has any non-compaction entry the model reads.
///
/// Why: history that was just summarised is one Compaction row — the
/// summary itself. Counting it as readable would have the next compaction
/// summarise that summary, forever; only real conversation content is worth
/// summarising again.
pub fn any_read<M>(history: &[Entry<M>]) -> bool {
    history
        .iter()
        .any(|entry| !matches!(entry.body, Body::Compaction(_)) && entry.read())
}

/// The last prompt of `history` the model reads; none past a summary.
pub fn last_prompt<M>(history: &[Entry<M>]) -> Option<&Prompt> {
    let last = history.iter().rev().find(|entry| entry.read())?;
    match &last.body {
        Body::Provider(prompt) => Some(prompt),
        _ => None,
    }
}

/// The result a tool call gets when its run ends before the call returns: a
/// stop a person asked for, or one the loop came to on its own.
pub const UNANSWERED: &str = "tool call did not return: the loop ended before it finished";

/// The result of the call `entry` stands for, as a run that ended before the
/// call returned leaves it: the place keeps what it was, and says why nothing
/// more came.
pub fn interrupted<M>(entry: &Entry<M>) -> ToolResult {
    let mut result = match &entry.body {
        Body::Provider(Prompt { content, .. }) => content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or_default();
    result.content = vec![ContentBlock::Text {
        text: UNANSWERED.into(),
    }];
    result.is_error = true;
    result.ended_at = Some(Utc::now());
    result
}

/// The tool results `last` is owed, when it is an answer that makes tool
/// calls: `results` in the order of their calls, then each call they leave
/// out, answered as interrupted. `None` when nothing is owed; a request that
/// owes results is refused.
pub fn owed(last: Option<&Prompt>, mut results: Vec<ToolResult>) -> Option<Prompt> {
    let last = last.filter(|last| last.role == Role::Assistant)?;
    let mut ordered = Vec::with_capacity(results.len());
    for call in last.tool_calls() {
        match results
            .iter()
            .position(|result| result.tool_use_id == call.id)
        {
            Some(at) => ordered.push(results.remove(at)),
            None => ordered.push(ToolResult {
                tool_use_id: call.id.clone(),
                name: call.name.clone(),
                content: vec![ContentBlock::Text {
                    text: UNANSWERED.into(),
                }],
                is_error: true,
                ..Default::default()
            }),
        }
    }
    ordered.extend(results);
    (!ordered.is_empty()).then(|| Prompt::tool_results(ordered))
}

/// What a tool the daemon died under is answered with on the next boot: its
/// side effects may be half done, so the model inspects before retrying.
pub const RECOVERED_TOOL_NOTE: &str = "[daemon restarted while this tool was running; the tool was terminated mid-execution and its side effects may have partially or fully occurred — inspect current state before retrying]";

/// What a call of the same round that never started is answered with.
pub const RECOVERED_UNRUN_TOOL_NOTE: &str =
    "[daemon restarted before this tool ran; the tool did not execute]";

/// What an answer cut off mid-stream is asked to go on from.
pub const RECOVERED_ANSWER_PROMPT: &str =
    "[daemon restarted while you were responding; please continue from where you left off]";

/// The result of the call `entry` stands for, as a daemon that died under the
/// call leaves it: what it printed already stands, and `note` says why
/// nothing more came.
pub fn interrupted_preserving_output<M>(entry: &Entry<M>, note: &str) -> ToolResult {
    let mut result = match &entry.body {
        Body::Provider(Prompt { content, .. }) => content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or_default();
    result
        .content
        .push(ContentBlock::Text { text: note.into() });
    result.is_error = true;
    result.ended_at = Some(Utc::now());
    result
}

/// The tool results the round ending at the end of `history` is still owed,
/// when the round is an answer that made calls: those of its calls nothing
/// answered yet, each answered with `note`. `None` when nothing is owed.
///
/// Why not `owed(last_prompt(..), ..)`: a round answers its calls one record
/// at a time, so the history can end with part of them done. A `last_prompt`
/// that lands on such a result sees no assistant turn and answers nothing,
/// and the calls it leaves out would stay unanswered for good.
pub fn owed_after_tool_results<M>(history: &[Entry<M>], note: &str) -> Option<Prompt> {
    let mut answered: HashSet<String> = HashSet::new();
    let mut asked: Option<&Prompt> = None;
    // Back from the newest entry the model reads, past the notices and the
    // half-written rows it never reads, to the answer the rear results answer
    // — and no further than the summary that ends the chain.
    for entry in history.iter().rev() {
        if entry.compacts() {
            break;
        }
        if !entry.read() {
            continue;
        }
        let Body::Provider(prompt) = &entry.body else {
            continue;
        };
        if prompt.role != Role::ToolResult {
            asked = Some(prompt);
            break;
        }
        answered.extend(prompt.content.iter().filter_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.tool_use_id.clone()),
            _ => None,
        }));
    }
    let asked = asked.filter(|asked| asked.role == Role::Assistant)?;
    let missing: Vec<ToolResult> = (asked.tool_calls())
        .filter(|call| !answered.contains(&call.id))
        .map(|call| ToolResult {
            tool_use_id: call.id.clone(),
            name: call.name.clone(),
            content: vec![ContentBlock::Text { text: note.into() }],
            is_error: true,
            ended_at: Some(Utc::now()),
            ..Default::default()
        })
        .collect();
    (!missing.is_empty()).then(|| Prompt::tool_results(missing))
}

// ---- The engine contracts ----
//
// The trait layer a conversation configures an agent's run through: what a
// provider streams, what a turn is configured with, what the loop tells the
// workspace as it goes. Both sides of the split compile against these — the
// conversation implements the modules, the agent crate runs the loop.

use crate::types::{ImageSource, ModelConfig, PromptDelta, ToolSpec};
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::broadcast;

/// A run the engine reads itself through: its history, the turn it is
/// writing, the queue behind it, and where it stands.
pub struct View<'a, M> {
    pub history: &'a [Entry<M>],
    pub writing: Option<&'a Entry<M>>,
    pub queue: &'a VecDeque<Queued<M>>,
    pub status: &'a Status,
}

/// One tool as the loop calls it: its spec, and the call that answers.
pub trait EngineTool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn call(
        &self,
        id: &str,
        input: serde_json::Value,
    ) -> BoxFuture<'_, Result<Vec<ContentBlock>, Box<dyn std::error::Error + Send + Sync>>>;
}

/// The provider, as the loop streams one turn from it.
pub trait ProviderModule: Send + Sync + 'static {
    fn stream(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: Vec<Prompt>,
        tools: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn std::error::Error + Send + Sync>>>;
}

pub type ResolveImage =
    Arc<dyn Fn(String) -> BoxFuture<'static, Option<ImageSource>> + Send + Sync>;
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionConfig {
    pub instructions: String,
    pub context_window: Option<u32>,
}

pub struct AgentConfig<M> {
    pub provider: Arc<dyn ProviderModule>,
    pub model: ModelConfig,
    pub session: String,
    pub system_prompt: Option<String>,
    pub tool_specs: Vec<ToolSpec>,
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

/// What the loop tells the workspace it is doing, as it does it: the history
/// changes, the events, and the seed a boot starts from.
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

/// The engine itself: it boots a run's handle from a seed, a config, and the
/// modules that hear the run.
pub trait EngineModule<M>: Send + 'static {
    type Handle: Clone + Send + Sync + 'static;

    fn boot(
        self,
        seed: Vec<Entry<M>>,
        config: Box<dyn ConfigModule<M>>,
        module: Box<dyn Module<M>>,
    ) -> BoxFuture<'static, Result<Self::Handle, AgentError>>;
}

/// The builder a conversation assembles its agent through.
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

/// The line a message is read after: who sent it, and when. The model reads
/// it as the metadata header a message carries before its body, spelled the
/// way the workspace's own info lines are.
fn sender_line(sender: &SenderInfo) -> String {
    let time = sender
        .sent_at
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let info = match &sender.from {
        Sender::Client {
            connect_id: _,
            machine,
        } => serde_json::json!({
            "source": "user",
            "machine": machine,
            "time": time,
        }),
        Sender::Agent { name } | Sender::Report { name } => serde_json::json!({
            "source": format!("agent:{name}"),
            "time": time,
        }),
        Sender::Anonymous => serde_json::json!({
            "source": "unknown",
            "time": time,
        }),
        Sender::Channel {
            channel,
            conversation,
            from,
            display,
            tips,
        } => {
            let mut info = serde_json::json!({
                "source": format!("{channel}:{}", display.as_deref().unwrap_or(from.as_str())),
                "time": time,
                "extra": { "conversation": conversation },
            });
            if let Some(tips) = tips {
                info["tips"] = serde_json::Value::String(tips.clone());
            }
            info
        }
    };
    format!("#[info({info})]")
}

/// The content a message is read as: its sender's line, then the message.
fn read_with_sender(sender: Option<&SenderInfo>, content: &[ContentBlock]) -> Vec<ContentBlock> {
    let line = sender.map(|sender| ContentBlock::Text {
        text: sender_line(sender),
    });
    line.into_iter().chain(content.iter().cloned()).collect()
}

/// What the model reads of `entry`: a prompt after its sender's line, a
/// compaction as the checkpoint it is, and a notice never.
pub fn render_with_sender(entry: &Entry<SenderInfo>) -> Option<Prompt> {
    match (&entry.body, &entry.meta) {
        (Body::Provider(prompt), Some(sender)) => Some(Prompt::new(
            prompt.role,
            read_with_sender(Some(sender), &prompt.content),
        )),
        _ => render(entry),
    }
}
