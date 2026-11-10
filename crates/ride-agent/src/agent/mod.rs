//! The agent: a task of its own, the one writer of its state, and the handle
//! it is driven by. Whatever is asked of it is taken one at a time, between
//! the steps of the run in flight; so a stop settles whole, and nothing comes
//! between a run stopping and the agent showing it.

mod step;
mod task;
#[cfg(test)]
mod tests;

use futures::future::BoxFuture;
use ride_kernel::{
    AgentError, Ask, ConfigModule, EngineModule, Entry, Module, Status, ToolResult, Usage, View,
};
use task::Task;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

/// The execution engine a [`ride_kernel::Kernel`] boots into a running [`Agent`].
pub struct Engine;

impl<M: Clone + Send + Sync + 'static> EngineModule<M> for Engine {
    type Handle = Agent<M>;

    fn boot(
        self,
        seed: Vec<Entry<M>>,
        config: Box<dyn ConfigModule<M>>,
        module: Box<dyn Module<M>>,
    ) -> BoxFuture<'static, Result<Self::Handle, AgentError>> {
        Box::pin(async move {
            let (status, statuses) = watch::channel(Status::Idle);
            let (context, contexts) = watch::channel(None);
            let mut task = Task::new(seed, config, module, status, context);
            task.recover().await?;
            let (commands, asked) = mpsc::unbounded_channel();
            tokio::spawn(task.serve(asked));
            Ok(Agent {
                commands,
                status: statuses,
                context: contexts,
            })
        })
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
    Resume(Vec<ToolResult>, oneshot::Sender<Result<(), AgentError>>),
    Inspect(Inspect<M>),
    Close(oneshot::Sender<()>),
    RetainInbox(std::collections::HashSet<Uuid>),
}

/// What is made of the agent as it is, in its task.
type Inspect<M> = Box<dyn FnOnce(&View<'_, M>) + Send>;

impl<M: Clone + Send + Sync + 'static> Agent<M> {
    /// Puts `ask` in the inbox: it is taken in after whatever came before it,
    /// under the id this returns, which its [`ride_kernel::Event::TookIn`]
    /// names when the take-in comes. An agent whose run stopped early goes on.
    /// Refused once the agent is closed.
    pub async fn send(&self, ask: Ask<M>) -> Result<Uuid, AgentError> {
        let sent = self.ask(|reply| Command::Send(ask, None, reply)).await;
        sent.unwrap_or(Err(AgentError::Closed))
    }

    /// Puts `ask` in the inbox under the id `as_id` names, which its
    /// [`ride_kernel::Event::TookIn`] names when the take-in comes: what a
    /// sender that keeps the message elsewhere under an id of its own uses, so
    /// the two tell of one message. [`Self::send`] makes an id instead.
    pub async fn send_as(&self, ask: Ask<M>, as_id: Uuid) -> Result<Uuid, AgentError> {
        let sent = self
            .ask(|reply| Command::Send(ask, Some(as_id), reply))
            .await;
        sent.unwrap_or(Err(AgentError::Closed))
    }

    /// Drops any queued item that came from the document's inbox
    /// ([`Self::send_as`]) whose id is no longer present in `keep`: what a
    /// take-back removed from the document must not reach the agent either.
    /// Items the agent was asked for directly are never dropped.
    pub fn retain_inbox(&self, keep: std::collections::HashSet<Uuid>) {
        let _ = self.commands.send(Command::RetainInbox(keep));
    }

    /// Stops the run in flight, and waits until it has settled: the answer as
    /// far as it got and the results of its tool calls are recorded, then
    /// why it stopped. What is queued stays queued, until the agent is asked
    /// for something again. Returns whether a run was in flight.
    pub async fn interrupt(&self) -> bool {
        self.ask(Command::Interrupt).await.unwrap_or(false)
    }

    /// Gives `results` to the tool calls they answer, answers the calls the
    /// history leaves out as interrupted, and goes on answering. Refused
    /// while a run is in flight.
    pub async fn resume_all(&self, results: Vec<ToolResult>) -> Result<(), AgentError> {
        let resumed = self.ask(|reply| Command::Resume(results, reply)).await;
        resumed.unwrap_or(Err(AgentError::Closed))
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
