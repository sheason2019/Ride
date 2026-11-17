//! The agent: a task of its own, the one writer of its state, and the handle
//! it is driven by. Whatever is asked of it is taken one at a time, between
//! the steps of the run in flight; so a stop settles whole, and nothing comes
//! between a run stopping and the agent showing it.

mod step;
mod task;
use crate::ai::{ToolResult, Usage};
use crate::workspace::engine::{
    AgentError, Ask, ConfigModule, EngineModule, Entry, Module, Status, View,
};
use futures::future::BoxFuture;
use task::Task;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

/// The agent engine. `settle_on_boot` says whether a boot settles a run the
/// document left writing: an owner's boot does (the process that ran it is
/// gone), a reader's does not (the run belongs to whoever is answering).
pub struct Engine {
    pub settle_on_boot: bool,
}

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
            task.recover_settled(self.settle_on_boot).await?;
            let (commands, asked) = mpsc::unbounded_channel();
            crate::platform::rt::spawn(task.serve(asked));
            Ok(Agent {
                commands,
                status: statuses,
                context: contexts,
            })
        })
    }
}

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
        bool,
        oneshot::Sender<Result<Uuid, AgentError>>,
    ),
    Interrupt(oneshot::Sender<bool>),
    Resume(Vec<ToolResult>, oneshot::Sender<Result<(), AgentError>>),
    Inspect(Inspect<M>),
    Close(oneshot::Sender<()>),
    RetainInbox(std::collections::HashSet<Uuid>),
}

type Inspect<M> = Box<dyn FnOnce(&View<'_, M>) + Send>;

impl<M: Clone + Send + Sync + 'static> Agent<M> {
    pub async fn send(&self, ask: Ask<M>) -> Result<Uuid, AgentError> {
        let sent = self
            .ask(|reply| Command::Send(ask, None, false, reply))
            .await;
        sent.unwrap_or(Err(AgentError::Closed))
    }

    pub async fn send_as(
        &self,
        ask: Ask<M>,
        as_id: Uuid,
        notification: bool,
    ) -> Result<Uuid, AgentError> {
        let sent = self
            .ask(|reply| Command::Send(ask, Some(as_id), notification, reply))
            .await;
        sent.unwrap_or(Err(AgentError::Closed))
    }

    pub fn retain_inbox(&self, keep: std::collections::HashSet<Uuid>) {
        let _ = self.commands.send(Command::RetainInbox(keep));
    }

    pub async fn interrupt(&self) -> bool {
        self.ask(Command::Interrupt).await.unwrap_or(false)
    }

    pub async fn resume_all(&self, results: Vec<ToolResult>) -> Result<(), AgentError> {
        let resumed = self.ask(|reply| Command::Resume(results, reply)).await;
        resumed.unwrap_or(Err(AgentError::Closed))
    }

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

    pub async fn close(&self) {
        let _ = self.ask(Command::Close).await;
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    pub fn context(&self) -> Option<Usage> {
        *self.context.borrow()
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command<M>) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        answer.await.ok()
    }
}
