//! The agent: a task of its own, the one writer of its state, and the handle
//! it is driven by. Whatever is asked of it is taken one at a time, between
//! the steps of the run in flight; so a stop settles whole, and nothing comes
//! between a run stopping and the agent showing it.
//!
//! The boot that once made the handle through the [`ride_std_core::engine`]
//! builder is a wire frame now: `ride-std::agent::boot` names the
//! conversation, carries the seed the workspace read from its store, and
//! starts the serve task here, inside this module's own pump.

use ride_std_core::engine::{AgentError, Ask, View};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use uuid::Uuid;

/// The handle a boot keeps, until the conversation closes its agent: the
/// commands the conversation drives the task through.
#[derive(Clone)]
pub(crate) struct Agent<M> {
    commands: UnboundedSender<Command<M>>,
}

impl<M> Agent<M> {
    /// The handle a boot hands back.
    pub(crate) fn new(commands: UnboundedSender<Command<M>>) -> Self {
        Self { commands }
    }
}

pub(crate) enum Command<M> {
    Send(
        Ask<M>,
        Option<Uuid>,
        bool,
        oneshot::Sender<Result<Uuid, AgentError>>,
    ),
    Interrupt(oneshot::Sender<bool>),
    Inspect(Inspect<M>),
    Close(oneshot::Sender<()>),
    RetainInbox(std::collections::HashSet<Uuid>),
}

type Inspect<M> = Box<dyn FnOnce(&View<'_, M>) + Send>;

impl<M: Clone + Send + Sync + 'static> Agent<M> {
    pub(crate) async fn send_as(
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

    pub(crate) fn retain_inbox(&self, keep: std::collections::HashSet<Uuid>) {
        let _ = self.commands.send(Command::RetainInbox(keep));
    }

    pub(crate) async fn interrupt(&self) -> bool {
        self.ask(Command::Interrupt).await.unwrap_or(false)
    }

    pub(crate) async fn inspect<R: Send + 'static>(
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

    pub(crate) async fn close(&self) {
        let _ = self.ask(Command::Close).await;
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command<M>) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        answer.await.ok()
    }
}
