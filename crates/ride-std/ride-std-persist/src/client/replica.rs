//! The copies this client holds, one per agent it has read.
//!
//! A copy is a one-way replica of the daemon's document: opened from the
//! snapshot the cache kept, caught up by the `agent-events` stream, and read
//! for the rows a screen draws.
//!
//! The copy on disk is a cache, never the record: a change reaches it through
//! the debounced writer, waiting on a client's own window, so a stream of
//! tokens does not rewrite a snapshot a token at a time.

use super::{cache, stream};
use crate::channels::{MovedEvent, PersistEvent, SyncFailedEvent};
use crate::doc::{Conversation, RowTouched};
use crate::persist::{PersistPolicy, Persister, start_persisting_with};
use crate::types::{InboxEntry, RowMove, Status};
use crate::wire::Failure;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

/// One agent's conversation as this client holds it: the document, the writer
/// that keeps its cached snapshot, and what it moved since the screen last read.
#[derive(Clone)]
pub(crate) struct Replica {
    view: Conversation,
    touched: Arc<Mutex<RowTouched>>,
    listing: Arc<Mutex<usize>>,
    _watch: Arc<loro::Subscription>,
    /// The debounced writer over the cached snapshot. It follows the document
    /// for as long as this copy is held, and ends with the last handle.
    _persister: Option<Arc<Persister>>,
}

impl Replica {
    fn open(agent_id: &str, snapshot: &[u8]) -> Result<Self, String> {
        Ok(Self::from_view(
            agent_id,
            Conversation::open_snapshot(snapshot)?,
        ))
    }

    fn from_view(agent_id: &str, view: Conversation) -> Self {
        let persister = cache::conversation(agent_id).ok().map(|dir| {
            Arc::new(start_persisting_with(
                view.document(),
                dir,
                PersistPolicy::client(),
            ))
        });
        Self {
            _persister: persister,
            ..Self::held(view)
        }
    }

    fn held(view: Conversation) -> Self {
        let touched: Arc<Mutex<RowTouched>> = Arc::default();
        let watch = view.watch_rows(Arc::clone(&touched));
        let listing = view.row_count();
        Self {
            view,
            touched,
            listing: Arc::new(Mutex::new(listing)),
            _watch: Arc::new(watch),
            _persister: None,
        }
    }

    pub(crate) fn view(&self) -> &Conversation {
        &self.view
    }

    pub(crate) fn status(&self) -> Option<Status> {
        self.view.state()
    }

    /// A cheap stamp of the live state: everything a screen draws beside the
    /// rows, written small, so a streamed token — which moves none of it —
    /// does not build the state whole on every frame.
    pub(crate) fn live_stamp(&self) -> String {
        use std::fmt::Write as _;
        let mut stamp = String::new();
        let _ = write!(
            stamp,
            "{}|{}|{}",
            self.view.inbox_count(),
            self.row_len(),
            self.status().map_or("", |status| status_tag(&status))
        );
        stamp
    }

    pub(crate) fn inbox(&self) -> Vec<InboxEntry> {
        self.view.inbox()
    }

    pub(crate) fn row_len(&self) -> usize {
        self.view.row_count()
    }

    pub(crate) fn record_at(&self, at: usize) -> Option<crate::types::Record> {
        self.view.record_at(at)
    }
}

fn status_tag(status: &Status) -> &'static str {
    match status {
        Status::Idle => "idle",
        Status::Answering => "answering",
        Status::Compacting => "compacting",
        Status::Interrupted => "interrupted",
        Status::Failed(_) => "failed",
    }
}

static REPLICAS: LazyLock<RwLock<HashMap<String, Replica>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// The one agent whose stream this client holds open.
static SELECTED: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));

fn lock() -> std::sync::RwLockReadGuard<'static, HashMap<String, Replica>> {
    REPLICAS.read().unwrap_or_else(|e| e.into_inner())
}

fn lock_mut() -> std::sync::RwLockWriteGuard<'static, HashMap<String, Replica>> {
    REPLICAS.write().unwrap_or_else(|e| e.into_inner())
}

/// Forgets every replica: a new daemon is a new copy, and nothing the previous
/// one left may stand in its place.
pub(crate) fn reset() {
    lock_mut().clear();
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn of(agent_id: &str) -> Result<Replica, Failure> {
    lock()
        .get(agent_id)
        .cloned()
        .ok_or_else(|| Failure::new("unopened", format!("agent `{agent_id}` is not held")))
}

pub(crate) fn holds(agent_id: &str) -> bool {
    lock().contains_key(agent_id)
}

/// The agent this client holds selected, if any.
pub(crate) fn selected() -> Option<String> {
    SELECTED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Selects `agent_id`: opens its cached copy — or a fresh one — and starts the
/// stream that keeps it current.
pub(crate) async fn select(agent_id: &str) -> Result<(), Failure> {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.to_string());
    ensure(agent_id).await?;
    if version_of(agent_id).is_some() {
        moved_whole(agent_id);
    }
    stream::open(agent_id);
    Ok(())
}

pub(crate) fn unselect() {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
    stream::close();
}

pub(crate) async fn forget(agent_id: &str) {
    drop_copy(agent_id);
}

/// Forgets this client's copy of `agent_id`, and the cache behind it, without
/// touching what is selected.
pub(crate) fn drop_copy(agent_id: &str) {
    lock_mut().remove(agent_id);
    cache::remove(agent_id);
}

/// The version this copy stands at, or `None` when the copy is empty.
pub(crate) fn version_of(agent_id: &str) -> Option<loro::VersionVector> {
    let version = of(agent_id).ok()?.view.version_now();
    (!version.is_empty()).then_some(version)
}

/// Opens the copy of `agent_id` this client keeps on disk, or a fresh empty
/// document when it keeps none.
pub(crate) async fn ensure(agent_id: &str) -> Result<(), Failure> {
    if holds(agent_id) {
        return Ok(());
    }
    let snapshot = cache::snapshot(agent_id)
        .ok()
        .and_then(|path| cache::read(&path));
    let replica = match snapshot {
        Some(bytes) => {
            Replica::open(agent_id, &bytes).map_err(|err| Failure::new("corrupt", err))?
        }
        None => Replica::from_view(agent_id, Conversation::from_doc(loro::LoroDoc::new())),
    };
    lock_mut().insert(agent_id.to_string(), replica);
    Ok(())
}

/// Applies an update the stream carried, then tells the screen what moved.
pub(crate) fn apply(agent_id: &str, bytes: Vec<u8>) -> Result<(), Failure> {
    let replica = of(agent_id)?;
    replica
        .view
        .apply(&bytes)
        .map_err(|err| Failure::new("corrupt", err))?;
    moved(agent_id, &replica);
    Ok(())
}

/// Takes `bytes` as the whole of this client's copy.
pub(crate) fn attach(agent_id: &str, bytes: &[u8]) -> Result<(), Failure> {
    let replica = Replica::open(agent_id, bytes).map_err(|err| Failure::new("corrupt", err))?;
    lock_mut().insert(agent_id.to_string(), replica);
    if let Ok(path) = cache::snapshot(agent_id) {
        crate::persist::write_atomic(&path, bytes)
            .map_err(|err| Failure::new("io", format!("{}: {err}", path.display())))?;
    }
    moved_whole(agent_id);
    Ok(())
}

/// Notes that a stream `Ready` landed for this copy.
pub(crate) fn note_ready(agent_id: &str) {
    if let Ok(replica) = of(agent_id) {
        moved(agent_id, &replica);
    }
}

/// The selected copy as it stands, told to the screen as the move it made.
fn moved(agent_id: &str, replica: &Replica) {
    if selected().as_deref() != Some(agent_id) {
        return;
    }
    let touched = std::mem::take(&mut *replica.touched.lock().unwrap_or_else(|e| e.into_inner()));
    let mut previous = replica.listing.lock().unwrap_or_else(|e| e.into_inner());
    let len = replica.row_len();
    let live_stamp = replica.live_stamp();
    let event = match crate::doc::row_move(touched, *previous, len) {
        RowMove::Whole => PersistEvent::Moved(MovedEvent {
            agent_id: agent_id.to_string(),
            whole: true,
            listing: Some(len as u64),
            changed: Vec::new(),
            live_stamp,
        }),
        RowMove::Rows { listing, changed } => PersistEvent::Moved(MovedEvent {
            agent_id: agent_id.to_string(),
            whole: false,
            listing: listing.map(|n| n as u64),
            changed: changed.into_iter().map(|n| n as u64).collect(),
            live_stamp,
        }),
    };
    *previous = len;
    announce(event);
}

/// Tells the screen that every row of `agent_id` is news.
pub(crate) fn moved_whole(agent_id: &str) {
    if selected().as_deref() != Some(agent_id) {
        return;
    }
    let (listing, live_stamp) = match of(agent_id) {
        Ok(replica) => {
            let _ = std::mem::take(&mut *replica.touched.lock().unwrap_or_else(|e| e.into_inner()));
            let len = replica.row_len();
            *replica.listing.lock().unwrap_or_else(|e| e.into_inner()) = len;
            (Some(len as u64), replica.live_stamp())
        }
        Err(_) => (None, String::new()),
    };
    announce(PersistEvent::Moved(MovedEvent {
        agent_id: agent_id.to_string(),
        whole: true,
        listing,
        changed: Vec::new(),
        live_stamp,
    }));
}

/// A move, told to the client module as a callback: nobody answers it.
pub(crate) fn announce(event: PersistEvent) {
    if let Ok(bytes) = serde_json::to_vec(&event) {
        let ctx = crate::ride::kernel::ride_network_host::Context::new();
        ctx.set_value("request", &bytes);
        ctx.set_value("callback", b"1".as_slice());
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = crate::ride::kernel::ride_network_host::emit(
                crate::channels::EVENT_CHANNEL.to_string(),
                &ctx,
            )
            .await;
        }));
    }
}

/// Tells the screen that this copy's stream broke, with the refusal the daemon
/// or the link gave.
pub(crate) fn failed(agent_id: &str, failure: Failure) {
    announce(PersistEvent::SyncFailed(SyncFailedEvent {
        agent_id: agent_id.to_string(),
        failure,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn hold(agent_id: &str, replica: Replica) {
        lock_mut().insert(agent_id.to_string(), replica);
        *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.to_string());
    }

    #[test]
    fn a_copy_with_no_base_names_no_version_to_the_daemon() {
        let agent_id = format!("empty-{}", Uuid::new_v4());
        hold(
            &agent_id,
            Replica::from_view(&agent_id, Conversation::from_doc(loro::LoroDoc::new())),
        );
        assert_eq!(
            version_of(&agent_id),
            None,
            "an empty copy must not ask the daemon to catch it up from nothing"
        );
    }

    #[test]
    fn a_copy_with_a_base_names_the_version_it_stands_at() {
        let agent_id = format!("based-{}", Uuid::new_v4());
        let view = Conversation::from_doc(loro::LoroDoc::new());
        view.set_state(&Status::Answering).expect("a state");
        hold(&agent_id, Replica::from_view(&agent_id, view));
        let version = version_of(&agent_id).expect("a copy with a base names one");
        assert!(!version.is_empty());
    }
}
