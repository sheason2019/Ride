//! Where a host plugs into an agent: what it keeps, and what it hears.

use crate::event::{Change, Event};
use futures::future::BoxFuture;
use tokio::sync::broadcast;

/// What an agent's history is kept in. The agent hands it each change in
/// order, exactly once, and lets the change take effect only once it
/// returns; so what is kept is always the start of what the agent holds. An
/// answer being written is kept from its start, and rewritten as it goes, at
/// most once a second, so a process that ends meanwhile loses little of it.
/// How safely, and what an error costs, is the store's own: the agent leaves
/// a change it refused unmade, but for a rewrite on the way.
pub trait Store<M>: Send + 'static {
    fn record<'a>(&'a mut self, change: Change<'a, M>) -> BoxFuture<'a, Result<(), String>>;
}

/// Keeps nothing.
impl<M: Sync> Store<M> for () {
    fn record<'a>(&'a mut self, _: Change<'a, M>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

/// What hears everything that happens to an agent. It is called in the
/// agent's task, in order, so it must not block.
pub trait Observer<M>: Send + 'static {
    fn observe(&self, event: &Event<M>);
}

/// Hears nothing.
impl<M> Observer<M> for () {
    fn observe(&self, _: &Event<M>) {}
}

impl<M: Clone + Send + 'static> Observer<M> for broadcast::Sender<Event<M>> {
    fn observe(&self, event: &Event<M>) {
        let _ = self.send(event.clone());
    }
}
