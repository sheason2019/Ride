//! The copies this client holds, one per agent it has read, and the writes a
//! screen decides.
//!
//! A copy is the daemon's document: opened from the snapshot the cache kept,
//! caught up by the stream, and read for the rows a screen draws. Writing to it
//! is a local change the stream pushes; the daemon applies it the way it
//! applies any import.
//!
//! The copy on disk is a cache, never the record: a change reaches it through
//! the debounced writer the daemon uses, waiting on a client's own window, so a
//! stream of tokens does not rewrite a snapshot a token at a time.

use super::{cache, stream};
use crate::channels::PersistEvent;
use crate::doc::{Conversation, RowTouched};
use crate::persist::{PersistPolicy, Persister, start_persisting_with};
use crate::types::{InboxEntry, RowMove, Status};
use crate::wire::Failure;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use uuid::Uuid;

/// One agent's conversation as this client holds it: the document, the writer
/// that keeps its cached snapshot, and what it moved since the screen last read.
///
/// A clone is a handle on the same document and the same writer, so a caller
/// reads the copy without taking it away from the screen that holds it.
#[derive(Clone)]
pub(crate) struct Replica {
    view: Conversation,
    touched: Arc<Mutex<RowTouched>>,
    listing: Arc<Mutex<usize>>,
    _watch: Arc<loro::Subscription>,
    /// Whether this copy began as a conversation the daemon sent or the cache
    /// kept, rather than an empty document this client made up to write into.
    /// A copy with no base has nothing to name to the daemon, so its
    /// subscription asks for the conversation whole; the flag is shared by
    /// every handle on the copy, because the base is the copy's, not one
    /// caller's.
    has_remote_base: Arc<AtomicBool>,
    /// The debounced writer over the cached snapshot. It follows the document
    /// for as long as this copy is held, and ends with the last handle.
    _persister: Option<Arc<Persister>>,
}

impl Replica {
    /// The copy `snapshot` holds, whole: a base the daemon sent or the cache
    /// kept.
    fn open(agent_id: &str, snapshot: &[u8]) -> Result<Self, String> {
        Ok(Self::from_view(
            agent_id,
            Conversation::open_snapshot(snapshot)?,
            true,
        ))
    }

    fn from_view(agent_id: &str, view: Conversation, has_remote_base: bool) -> Self {
        let persister = cache::conversation(agent_id).ok().map(|dir| {
            Arc::new(start_persisting_with(
                view.document(),
                dir,
                PersistPolicy::client(),
            ))
        });
        Self {
            _persister: persister,
            ..Self::held(view, has_remote_base)
        }
    }

    /// A copy with no cache behind it: the document and what it moved, with
    /// nothing yet writing it out.
    fn held(view: Conversation, has_remote_base: bool) -> Self {
        let touched: Arc<Mutex<RowTouched>> = Arc::default();
        let watch = view.watch_rows(Arc::clone(&touched));
        let listing = view.row_count();
        Self {
            view,
            touched,
            listing: Arc::new(Mutex::new(listing)),
            _watch: Arc::new(watch),
            has_remote_base: Arc::new(AtomicBool::new(has_remote_base)),
            _persister: None,
        }
    }

    /// Whether this copy began as a conversation rather than a document made
    /// up to write into: what its subscription may name to the daemon.
    pub(crate) fn has_base(&self) -> bool {
        self.has_remote_base.load(Ordering::Relaxed)
    }

    /// Notes that the copy holds a conversation now — the cache had one, or a
    /// frame landed — so the version it stands at is one the daemon can aim
    /// from.
    fn note_base(&self) {
        self.has_remote_base.store(true, Ordering::Relaxed);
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
    // What the cache held is what a screen opens on, before the stream says
    // anything: the rows are news even though nothing moved this instant.
    if has_base(agent_id) {
        moved_whole(agent_id);
    }
    // A copy with a base asks the daemon from the version it stands at; one
    // with none asks for the conversation whole, since its empty version names
    // nothing a daemon could aim from.
    stream::open(agent_id, version_of(agent_id));
    Ok(())
}

pub(crate) fn unselect() {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
    stream::close();
}

pub(crate) async fn forget(agent_id: &str) {
    lock_mut().remove(agent_id);
    cache::remove(agent_id);
}

/// Forgets this client's copy of `agent_id`, and the cache behind it, without
/// touching what is selected: a copy that would not take an update is one the
/// daemon cannot aim from any more, and dropping it makes the next frame start
/// the copy again from the conversation whole.
pub(crate) fn drop_copy(agent_id: &str) {
    lock_mut().remove(agent_id);
    cache::remove(agent_id);
}

/// Whether this copy began as a conversation the daemon sent or the cache
/// kept.
pub(crate) fn has_base(agent_id: &str) -> bool {
    of(agent_id).is_ok_and(|replica| replica.has_base())
}

/// The version this copy stands at, when it began as a conversation: what its
/// stream is asked from, so the daemon answers with the ops that moved instead
/// of the conversation again. None for a copy with no base — a fresh document's
/// empty version names nothing the daemon could aim from.
pub(crate) fn version_of(agent_id: &str) -> Option<loro::VersionVector> {
    if !has_base(agent_id) {
        return None;
    }
    let version = of(agent_id).ok()?.view.version_now();
    (!version.is_empty()).then_some(version)
}

/// Opens the copy of `agent_id` this client keeps on disk, or a fresh empty
/// document when it keeps none: a screen may write a message into a
/// conversation it has never read, and the daemon takes it from there.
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
        None => Replica::from_view(
            agent_id,
            Conversation::from_doc(loro::LoroDoc::new()),
            // Nothing arrived yet: the daemon has named no version for this
            // copy, so its subscription asks for the conversation whole.
            false,
        ),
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
    replica.note_base();
    moved(agent_id, &replica);
    Ok(())
}

/// Takes `bytes` as the whole of this client's copy: the first frame of a
/// conversation, or the whole of one the daemon sent because this side held
/// none. This is the one write of the cached snapshot made whole and at once —
/// the base everything after it is debounced against.
pub(crate) fn attach(agent_id: &str, bytes: &[u8]) -> Result<(), Failure> {
    let replica = Replica::open(agent_id, bytes).map_err(|err| Failure::new("corrupt", err))?;
    lock_mut().insert(agent_id.to_string(), replica);
    if let Ok(path) = cache::snapshot(agent_id) {
        cache::write(&path, bytes)
            .map_err(|err| Failure::new("io", format!("{}: {err}", path.display())))?;
    }
    moved_whole(agent_id);
    Ok(())
}

/// Notes what a daemon's `Ready` made of this copy: the daemon has named a
/// version for it, so the next subscription may ask from where it stands, and
/// the rows are news.
pub(crate) fn note_ready(agent_id: &str) {
    if let Ok(replica) = of(agent_id) {
        replica.note_base();
        moved(agent_id, &replica);
    }
}

/// Starts this client's copy of `agent_id` as an empty document the daemon has
/// not named a version for yet: what a screen writes into before any
/// conversation arrived. A copy with no base is not one the daemon can aim
/// from, so nothing here is written to the cache until a frame lands.
pub(crate) fn attach_empty(agent_id: &str) -> Result<(), Failure> {
    if holds(agent_id) {
        return Ok(());
    }
    let replica = Replica::from_view(
        agent_id,
        Conversation::from_doc(loro::LoroDoc::new()),
        false,
    );
    lock_mut().insert(agent_id.to_string(), replica);
    Ok(())
}

/// The selected copy as it stands, told to the screen as the move it made.
fn moved(agent_id: &str, replica: &Replica) {
    if selected().as_deref() != Some(agent_id) {
        return;
    }
    let touched = std::mem::take(&mut *replica.touched.lock().unwrap_or_else(|e| e.into_inner()));
    let mut previous = replica.listing.lock().unwrap_or_else(|e| e.into_inner());
    let len = replica.row_len();
    let event = match crate::doc::row_move(touched, *previous, len) {
        RowMove::Whole => PersistEvent::Moved {
            agent_id: agent_id.to_string(),
            whole: true,
            listing: Some(len),
            changed: Vec::new(),
        },
        RowMove::Rows { listing, changed } => PersistEvent::Moved {
            agent_id: agent_id.to_string(),
            whole: false,
            listing,
            changed,
        },
    };
    *previous = len;
    announce(event);
}

/// Tells the screen that every row of `agent_id` is news, without waiting for
/// the copy to move: a first read of what the cache held, or a conversation
/// that replaced the whole copy.
pub(crate) fn moved_whole(agent_id: &str) {
    if selected().as_deref() != Some(agent_id) {
        return;
    }
    if let Ok(replica) = of(agent_id) {
        let _ = std::mem::take(&mut *replica.touched.lock().unwrap_or_else(|e| e.into_inner()));
        *replica.listing.lock().unwrap_or_else(|e| e.into_inner()) = replica.row_len();
    }
    announce(PersistEvent::Moved {
        agent_id: agent_id.to_string(),
        whole: true,
        listing: of(agent_id).ok().map(|replica| replica.row_len()),
        changed: Vec::new(),
    });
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
    announce(PersistEvent::SyncFailed {
        agent_id: agent_id.to_string(),
        failure,
    });
}

// ---- writes a screen decides ----
//
// A write lands in this client's copy first and reaches the daemon after: the
// screen reads its own message at once, and a daemon that is away is a push
// still to make, not a write refused. `Ready` is what makes the push possible,
// and the push is what it does then.

/// The turn and the state it asks for, in one write: a pass woken by the state
/// finds the turn to run on already there.
pub(crate) async fn ask_with_turn(agent_id: &str, entry: &InboxEntry) -> Result<Uuid, Failure> {
    ensure(agent_id).await?;
    let replica = of(agent_id)?;
    replica
        .view
        .set_state(&Status::Answering)
        .map_err(corrupt)?;
    replica.view.inbox_append(entry).map_err(corrupt)?;
    moved(agent_id, &replica);
    push_pending(agent_id).await;
    Ok(entry.id)
}

/// Takes back the newest message the daemon has not read yet.
pub(crate) async fn withdraw(agent_id: &str) -> Result<Option<InboxEntry>, Failure> {
    ensure(agent_id).await?;
    let replica = of(agent_id)?;
    let taken = replica.view.inbox_take().map_err(corrupt)?;
    if taken.is_none() {
        return Ok(None);
    }
    moved(agent_id, &replica);
    push_pending(agent_id).await;
    Ok(taken)
}

pub(crate) async fn set_state(agent_id: &str, status: &Status) -> Result<(), Failure> {
    ensure(agent_id).await?;
    let replica = of(agent_id)?;
    replica.view.set_state(status).map_err(corrupt)?;
    moved(agent_id, &replica);
    push_pending(agent_id).await;
    Ok(())
}

pub(crate) async fn set_config(
    agent_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(), Failure> {
    ensure(agent_id).await?;
    let replica = of(agent_id)?;
    replica.view.set_config(model, effort).map_err(corrupt)?;
    moved(agent_id, &replica);
    push_pending(agent_id).await;
    Ok(())
}

/// Pushes this copy's ops the daemon lacks, as an `Update` frame on its stream.
/// Best effort: a copy with no link, or one the daemon has not named a version
/// for yet, is a write still to send, and the `Ready` that follows the next
/// subscription sends it. A screen's write never fails for want of a wire.
pub(crate) async fn push_pending(agent_id: &str) {
    let Some(server_vv) = stream::server_version(agent_id) else {
        return;
    };
    let Ok(replica) = of(agent_id) else {
        return;
    };
    let Some(bytes) = replica.view.update_since(&server_vv) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    let Ok(text) = serde_json::to_string(&crate::wire::SyncFrame::Update {
        update: crate::wire::encode_bytes(&bytes),
    }) else {
        return;
    };
    if stream::write(agent_id, text).await {
        stream::note_pushed(agent_id, replica.view.version_now());
    }
}

fn corrupt(err: String) -> Failure {
    Failure::new("corrupt", err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hold(agent_id: &str, replica: Replica) {
        lock_mut().insert(agent_id.to_string(), replica);
        *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.to_string());
    }

    #[test]
    fn a_copy_with_no_base_names_no_version_to_the_daemon() {
        let agent_id = format!("empty-{}", Uuid::new_v4());
        hold(
            &agent_id,
            Replica::from_view(
                &agent_id,
                Conversation::from_doc(loro::LoroDoc::new()),
                false,
            ),
        );
        assert!(!has_base(&agent_id));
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
        hold(&agent_id, Replica::from_view(&agent_id, view, true));
        assert!(has_base(&agent_id));
        let version = version_of(&agent_id).expect("a copy with a base names one");
        assert!(!version.is_empty());
    }

    #[test]
    fn a_ready_makes_a_copy_into_one_the_daemon_can_aim_from() {
        let agent_id = format!("ready-{}", Uuid::new_v4());
        let view = Conversation::from_doc(loro::LoroDoc::new());
        view.set_state(&Status::Interrupted).expect("a state");
        hold(&agent_id, Replica::from_view(&agent_id, view, false));
        assert!(!has_base(&agent_id));

        note_ready(&agent_id);

        assert!(has_base(&agent_id), "the daemon named a version for it");
        assert_eq!(version_of(&agent_id).map(|vv| vv.is_empty()), Some(false));
    }

    #[test]
    fn a_screen_writes_into_a_copy_it_never_read() {
        let agent_id = format!("write-{}", Uuid::new_v4());
        hold(
            &agent_id,
            Replica::from_view(
                &agent_id,
                Conversation::from_doc(loro::LoroDoc::new()),
                false,
            ),
        );
        let entry = InboxEntry {
            id: Uuid::new_v4(),
            role: crate::ride::std_provider::types::Role::User,
            content: vec![crate::ride::std_provider::types::ContentBlock::Text(
                "hello".into(),
            )],
            sent_at: chrono::Utc::now(),
            extra: Default::default(),
            taken: None,
            notification: false,
        };
        let written = wit_bindgen::rt::async_support::block_on(ask_with_turn(&agent_id, &entry));
        assert_eq!(written.expect("the write lands"), entry.id);
        let replica = of(&agent_id).expect("a copy");
        assert_eq!(replica.inbox().len(), 1);
        // Nothing has named a version yet, so the push is still to send.
        assert!(!has_base(&agent_id));
    }
}
