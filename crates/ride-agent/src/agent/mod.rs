//! The agent: a task of its own, the one writer of its state, and the handle
//! it is driven by. Whatever is asked of it is taken one at a time, between
//! the steps of the run in flight; so a stop settles whole, and nothing comes
//! between a run stopping and the agent showing it.

mod step;
mod task;
#[cfg(test)]
mod tests;

use crate::entry::{Body, Entry};
use crate::error::AgentError;
use crate::event::{Ask, Queued};
use crate::slot::{Observer, Store};
use crate::tool::Tool;
use futures::FutureExt;
use futures::future::BoxFuture;
use ride_ai::{ContentBlock, ImageSource, ModelConfig, Prompt, Protocol, Role, ToolResult, Usage};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::Arc;
use task::Task;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

/// What a run runs with, from its start to its end.
pub struct AgentConfig<M> {
    pub protocol: Protocol,
    pub model: ModelConfig,
    /// Who this run is, as a UUID: the agent's id, or a narrator's. Sent with
    /// every request as its session, so a gateway that routes by one routes
    /// by the conversation. It is a UUID because a gateway may read it as a
    /// request id and hold it to a length — GLM refuses one under six
    /// characters, and `ride` is four.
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
}

/// Reads the image a request's `url` names, for the model to see it. The
/// history keeps a reference; the bytes are read only as a request goes out.
pub type ResolveImage =
    Arc<dyn Fn(String) -> BoxFuture<'static, Option<ImageSource>> + Send + Sync>;

/// Names the file an image a request's `url` is kept in, for the model to
/// point a tool at: the path on the machine the tools run on, or `None` for
/// a handle this keeper does not know.
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

impl<M> AgentConfig<M> {
    /// The prompts a request sends: the system prompt, then the history.
    fn request(&self, history: &[Entry<M>]) -> Vec<Prompt> {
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

/// What an agent is doing. A run that stopped early leaves why, until the
/// agent is asked for something again or its history is replaced.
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
    /// Whether a run is in flight.
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }

    fn stopped(&self) -> bool {
        matches!(self, Status::Interrupted | Status::Failed(_))
    }
}

/// The agent as it is, between two changes.
pub struct View<'a, M> {
    /// From the last compaction on.
    pub history: &'a [Entry<M>],
    /// The answer or the summary being written, as far as it got: recorded
    /// as the head after `history` when it started, which it joins whole
    /// once it ends.
    pub writing: Option<&'a Entry<M>>,
    /// Oldest first, each with the id its send gave it.
    pub queue: &'a VecDeque<Queued<M>>,
    pub status: &'a Status,
    /// The results of the last answer's tool calls that returned, before
    /// their batch is recorded.
    pub results: &'a [ToolResult],
}

impl<M> View<'_, M> {
    /// The last entry of the history, if any.
    pub fn head(&self) -> Option<Uuid> {
        self.history.last().map(|entry| entry.id)
    }
}

/// A live agent. Its clones are the same agent, which runs whenever it is
/// idle with something to do, and ends once every handle is dropped,
/// stopping the run in flight.
#[derive(Clone)]
pub struct Agent<M> {
    commands: UnboundedSender<Command<M>>,
    status: watch::Receiver<Status>,
    context: watch::Receiver<Option<Usage>>,
}

enum Command<M> {
    Send(
        Ask<M>,
        Option<Uuid>,
        oneshot::Sender<Result<Uuid, AgentError>>,
    ),
    Interrupt(oneshot::Sender<bool>),
    Withdraw(oneshot::Sender<Option<Ask<M>>>),
    Reset(
        Vec<Entry<M>>,
        Option<String>,
        oneshot::Sender<Result<(), AgentError>>,
    ),
    Resume(Vec<ToolResult>, oneshot::Sender<Result<(), AgentError>>),
    /// A record to append without starting a run: a cue the agent reads on
    /// its next turn.
    Note(Body, oneshot::Sender<Result<(), AgentError>>),
    Inspect(Inspect<M>),
    Close(oneshot::Sender<()>),
}

/// What is made of the agent as it is, in its task.
type Inspect<M> = Box<dyn FnOnce(&View<'_, M>) + Send>;

impl<M: Clone + Send + Sync + 'static> Agent<M> {
    /// An agent that goes on from `seed`, a history already kept in `store`,
    /// once what a run cut off with its process left is settled: the answer
    /// it was writing ends cut, as interrupted, and the tool calls the
    /// history leaves unanswered are answered. Each run is on
    /// the config `configure` gives as it starts; a run it gives none fails.
    /// What happens is told to `observer`. The agent is a Tokio task, so this
    /// is called inside a Tokio runtime.
    pub async fn spawn<C, F>(
        seed: Vec<Entry<M>>,
        configure: C,
        store: impl Store<M>,
        observer: impl Observer<M>,
    ) -> Result<Self, AgentError>
    where
        C: Fn() -> F + Send + 'static,
        F: Future<Output = Result<Arc<AgentConfig<M>>, String>> + Send + 'static,
    {
        Self::spawn_waiting(seed, configure, store, observer, None).await
    }

    /// Like [`Agent::spawn`], but leaves the tool call `waiting` unanswered,
    /// with the calls before it, for [`Agent::resume`] to give its result.
    /// The history otherwise settles as [`Agent::spawn`] settles it.
    pub async fn spawn_waiting<C, F>(
        seed: Vec<Entry<M>>,
        configure: C,
        store: impl Store<M>,
        observer: impl Observer<M>,
        waiting: Option<&str>,
    ) -> Result<Self, AgentError>
    where
        C: Fn() -> F + Send + 'static,
        F: Future<Output = Result<Arc<AgentConfig<M>>, String>> + Send + 'static,
    {
        let (status, statuses) = watch::channel(Status::Idle);
        let (context, contexts) = watch::channel(None);
        let configure = Box::new(move || configure().boxed());
        let (store, observer) = (Box::new(store), Box::new(observer));
        let mut task = Task::new(seed, configure, store, observer, status, context);
        task.recover(waiting).await?;
        let (commands, asked) = mpsc::unbounded_channel();
        tokio::spawn(task.serve(asked));
        Ok(Self {
            commands,
            status: statuses,
            context: contexts,
        })
    }

    /// Puts `ask` in the inbox: it is taken in after whatever came before it,
    /// under the id this returns, which its [`Event::TookIn`] names when the
    /// take-in comes. An agent whose run stopped early goes on. Refused once
    /// the agent is closed.
    pub async fn send(&self, ask: Ask<M>) -> Result<Uuid, AgentError> {
        let sent = self.ask(|reply| Command::Send(ask, None, reply)).await;
        sent.unwrap_or(Err(AgentError::Closed))
    }

    /// Puts `ask` in the inbox under the id `as_id` names, which its
    /// [`Event::TookIn`] names when the take-in comes: what a sender that
    /// keeps the message elsewhere under an id of its own uses, so the two
    /// tell of one message. [`Self::send`] makes an id instead.
    pub async fn send_as(&self, ask: Ask<M>, as_id: Uuid) -> Result<Uuid, AgentError> {
        let sent = self
            .ask(|reply| Command::Send(ask, Some(as_id), reply))
            .await;
        sent.unwrap_or(Err(AgentError::Closed))
    }

    /// Stops the run in flight, and waits until it has settled: the answer as
    /// far as it got and the results of its tool calls are recorded, then
    /// why it stopped. What is queued stays queued, until the agent is asked
    /// for something again. Returns whether a run was in flight.
    pub async fn interrupt(&self) -> bool {
        self.ask(Command::Interrupt).await.unwrap_or(false)
    }

    /// Takes back the newest of the inbox, which is then never taken in:
    /// none once the inbox is empty.
    pub async fn withdraw(&self) -> Result<Option<Ask<M>>, AgentError> {
        self.ask(Command::Withdraw).await.ok_or(AgentError::Closed)
    }

    /// The ids of what is queued, oldest first: what a host that keeps each
    /// message elsewhere under an id of its own reads, to tell the ones its
    /// queue will still take in from the ones it already has.
    pub async fn queued_ids(&self) -> Vec<Uuid> {
        self.inspect(|view| view.queue.iter().map(|queued| queued.id).collect())
            .await
            .unwrap_or_default()
    }

    /// Replaces the history with `entries`, already kept up to their last,
    /// with nothing queued; the tool calls it leaves unanswered are answered.
    /// Refused while a run is in flight.
    pub async fn reset(&self, entries: Vec<Entry<M>>) -> Result<(), AgentError> {
        let reset = self.ask(|reply| Command::Reset(entries, None, reply)).await;
        reset.unwrap_or(Err(AgentError::Closed))
    }

    /// Like [`Agent::reset`], but leaves the tool call `waiting` for
    /// [`Agent::resume`]: what a question rolled back to is answered again.
    pub async fn reset_waiting(
        &self,
        entries: Vec<Entry<M>>,
        waiting: &str,
    ) -> Result<(), AgentError> {
        let reset = self
            .ask(|reply| Command::Reset(entries, Some(waiting.to_string()), reply))
            .await;
        reset.unwrap_or(Err(AgentError::Closed))
    }

    /// Gives `result` to the tool call it answers, answers the calls the
    /// history leaves out as interrupted, and goes on answering. Refused
    /// while a run is in flight.
    pub async fn resume(&self, result: ToolResult) -> Result<(), AgentError> {
        self.resume_all(vec![result]).await
    }

    /// Like [`Agent::resume`], with the results of several calls at once:
    /// what a question rolled back to answers, beside the calls whose
    /// results it kept.
    pub async fn resume_all(&self, results: Vec<ToolResult>) -> Result<(), AgentError> {
        let resumed = self.ask(|reply| Command::Resume(results, reply)).await;
        resumed.unwrap_or(Err(AgentError::Closed))
    }

    /// Records `body` at the head without starting a run: a cue for the next
    /// turn. A run in flight takes it once it ends.
    pub async fn note(&self, body: Body) -> Result<(), AgentError> {
        let noted = self.ask(|reply| Command::Note(body, reply)).await;
        noted.unwrap_or(Err(AgentError::Closed))
    }

    /// What `f` makes of the agent as it is, between two changes. It runs in
    /// the agent's task, so it must not block.
    pub async fn inspect<R: Send + 'static>(
        &self,
        f: impl FnOnce(&View<'_, M>) -> R + Send + 'static,
    ) -> Result<R, AgentError> {
        let inspect = |reply: oneshot::Sender<R>| {
            Command::Inspect(Box::new(move |view| {
                let _ = reply.send(f(view));
            }))
        };
        self.ask(inspect).await.ok_or(AgentError::Closed)
    }

    /// Refuses whatever is sent or reset from now on, then stops the run in
    /// flight, and waits until it has settled.
    pub async fn close(&self) {
        let _ = self.ask(Command::Close).await;
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// How much of the context the history takes, as the provider last
    /// counted it: the answer being written's request as far as it is
    /// reported, or else the last answer's. None past a compaction until an
    /// answer is counted, and never estimated.
    pub fn context(&self) -> Option<Usage> {
        *self.context.borrow()
    }

    /// Hands the agent the `command` that answers on what it is given, and
    /// waits for the answer: none from an agent that is gone.
    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command<M>) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        answer.await.ok()
    }
}
