//! What a conversation tells the workspace without being asked: the rows that
//! moved — so a listing re-reads the agent's row — and the state a client
//! imported — so the daemon settles or cancels the run a screen asked about.
//!
//! This is the one direction the persistence module speaks first on the
//! daemon's side. Everything else the workspace asks.
//!
//! Every watch lives in the [`Watches`] its open holds: dropping the open drops
//! the subscriptions and aborts the task reading them, so a conversation a
//! `Close` ended keeps neither itself nor its document alive.

use crate::channels::PersistEvent;
use crate::doc::{Conversation, RowTouched};
use crate::types::RowMove;
use std::sync::{Arc, Mutex};

/// The watches one open carries: the document subscriptions, kept so that
/// dropping this drops them, and the handle that stops the row reader's task.
pub(crate) struct Watches {
    _subscriptions: Vec<loro::Subscription>,
    abort: Option<futures::future::AbortHandle>,
}

impl Drop for Watches {
    fn drop(&mut self) {
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
    }
}

/// Starts the watches a freshly opened document needs, handing back what keeps
/// them alive.
pub(crate) fn watch(agent_id: &str, conversation: &Conversation) -> Watches {
    let mut subscriptions = vec![watch_state(agent_id, conversation)];
    let (rows, abort) = watch_rows(agent_id, conversation);
    subscriptions.extend(rows);
    Watches {
        _subscriptions: subscriptions,
        abort: Some(abort),
    }
}

/// Tells the workspace which rows moved, once a burst of writes settles: a
/// stream writing a token at a time is one announcement a window.
fn watch_rows(
    agent_id: &str,
    conversation: &Conversation,
) -> ([loro::Subscription; 2], futures::future::AbortHandle) {
    let touched: Arc<Mutex<RowTouched>> = Arc::default();
    let (moved, mut moves) = tokio::sync::mpsc::unbounded_channel::<()>();
    let woke = moved.clone();
    let watched = conversation.subscribe(move || {
        let _ = woke.send(());
    });
    let rows = conversation.watch_rows(Arc::clone(&touched));
    let held = conversation.clone();
    let id = agent_id.to_string();
    let (abort, registration) = futures::future::AbortHandle::new_pair();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let serving = async move {
            let mut listing = held.row_count();
            while moves.recv().await.is_some() {
                crate::platform::sleep(super::sessions::PUSH_WINDOW).await;
                while moves.try_recv().is_ok() {}
                let taken = std::mem::take(&mut *touched.lock().unwrap_or_else(|e| e.into_inner()));
                let len = held.row_count();
                let event = match crate::doc::row_move(taken, listing, len) {
                    RowMove::Whole => PersistEvent::Moved {
                        agent_id: id.clone(),
                        whole: true,
                        listing: Some(len),
                        changed: Vec::new(),
                    },
                    RowMove::Rows { listing, changed } => PersistEvent::Moved {
                        agent_id: id.clone(),
                        whole: false,
                        listing,
                        changed,
                    },
                };
                listing = len;
                announce(event).await;
                // A turn a screen left waiting is what a pass wakes on. An
                // empty inbox says nothing, so a streamed token — which moves
                // no inbox — costs no frame.
                if held.inbox_has_waiting() {
                    announce(PersistEvent::InboxWaiting {
                        agent_id: id.clone(),
                    })
                    .await;
                }
            }
        };
        let _ = futures::future::Abortable::new(serving, registration).await;
    }));
    ([watched, rows], abort)
}

/// Tells the workspace when a state arrived from the far end: a stop or a
/// compaction a screen asked for, which only the daemon can carry out.
fn watch_state(agent_id: &str, conversation: &Conversation) -> loro::Subscription {
    let id = agent_id.to_string();
    let watched = conversation.clone();
    conversation.subscribe_state(move || {
        let watched = watched.clone();
        let id = id.clone();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let Some(status) = watched.state() else {
                return;
            };
            announce(PersistEvent::StateImported {
                agent_id: id,
                status,
            })
            .await;
        }));
    })
}

/// Writes `event` to the workspace as a callback: nobody answers, so its
/// failure is nobody's.
pub(crate) async fn announce(event: PersistEvent) {
    if let Ok(bytes) = serde_json::to_vec(&event) {
        crate::network::announce(crate::channels::EVENT_CHANNEL, &bytes).await;
    }
}
