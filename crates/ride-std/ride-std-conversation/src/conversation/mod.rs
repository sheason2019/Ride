//! The conversation itself: one Loro document per agent, the whole truth of
//! what was said and what it made. There is no head pointing at the
//! document — a rewind ends it at a record, a fork copies what it holds up
//! to one — so every read is taken from it, oldest first, and every write
//! lands in it as it happens. The document is also where a client's copy
//! opens from: `snapshot` exports it whole, and a copy read from bytes does
//! what a kept one does, only without a directory to write to.
//!
//! What the methods share lives beside them: the reading of rows in `rows`,
//! the writing in `write`, the streaming head in `draft`, the inbox in
//! `inbox`, and the tallies in `collect`.

mod collect;
mod draft;
mod inbox;
mod rows;
mod write;

// The methods' shared ground: the free functions of each file are the rest
// of the module's vocabulary, so every file sees the whole of it.
pub use inbox::*;
pub use rows::*;
pub use write::*;

use ride_std_core::error::RideError;

/// The guest's own clock, set by the module that hosts the document: the
/// workspace's pump and WIT bindings are its own, and the persist loop's
/// window needs them. A host that never sets one never persists — a reader
/// (a client's copy) opens no loop at all, so it never reaches for it.
pub type Sleeper = Arc<dyn Fn(Duration) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

static SLEEPER: std::sync::LazyLock<std::sync::Mutex<Sleeper>> = std::sync::LazyLock::new(|| {
    std::sync::Mutex::new(Arc::new(|_| Box::pin(std::future::pending()) as _))
});

/// Sets the clock the document's persistence waits on. The workspace does
/// this once, where its pump starts.
pub fn set_sleeper(
    sleep: impl Fn(Duration) -> futures::future::BoxFuture<'static, ()> + Send + Sync + 'static,
) {
    *SLEEPER.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(sleep);
}

pub async fn sleep(dur: Duration) {
    let sleep = SLEEPER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    (sleep)(dur).await
}

use crate::prompt::State;
use crate::store::model::prompts;
use chrono::{DateTime, Utc};
use loro::{ContainerTrait, ExportMode, LoroDoc, LoroMap, LoroText, Subscription};
use ride_std_core::types::{ContentBlock, Role, ToolResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SNAPSHOT: &str = "snapshot.loro";
/// How long a change waits for the snapshot that carries it: changes inside
/// the window share one write — a stream writing a token at a time is one
/// write a window, not one a token — and the write that closes the window
/// takes every change inside it. A crash loses at most the window, and what
/// a client was already told is a change the same document takes back over
/// the next connection.
const SNAPSHOT_WINDOW: Duration = Duration::from_secs(1);

/// How much of a conversation one update carries.
///
/// A conversation of hundreds of megabytes is sent in pieces, and a piece is
/// an update Loro merges on its own: a client applies each as it lands, so the
/// first rows are drawn long before the last has arrived.
const FRAME_BYTES: usize = 256 * 1024;

const PROMPTS: &str = "prompts";
/// The place a tool call keeps of its result, and the place that result keeps
/// of its call: the two are bound to each other by their places, which is what
/// lets a screen read one from the other at a place rather than by a search.
const CALL: &str = "call";
const RESULT: &str = "result";
const ID: &str = "id";
/// The record being written, by place: what the provider sends from here on is
/// that record's content.
const WRITING: &str = "writing";
/// The content blocks a record closed, in order.
const BLOCKS: &str = "blocks";
const TEXT: &str = "text";
const SIGNATURE: &str = "signature";
/// What the requests that wrote the conversation were counted, added up: one
/// value for the whole conversation, kept as it grows. The document carries
/// its own history, so a rewind takes the total back with everything else —
/// nothing is counted again by walking the records.
const SPENT: &str = "spent";
/// The messages waiting to be taken in, oldest first: what a client appended
/// and the agent has yet to read. Each entry is one JSON line by its id, so
/// the list only ever grows at its end and loses from the middle — a client
/// and the daemon never rewrite what the other wrote.
const INBOX: &str = "inbox";
/// An agent's self: the persona it wrote for itself. It follows the
/// conversation, so a rewind takes back what a discarded answer wrote and a
/// fork carries what it can reach.
const PERSONA_STATE: &str = "persona";
/// What the agent is doing, and what a client wants it to do: one field both
/// sides say a state in. A draft — `Answering`, `Compacting` — is the
/// daemon's, written as the run moves; a client writes `Interrupted` for a
/// run it wants stopped. A draft found on a document this process just
/// opened is a run whose process is gone, and is read as interrupted.
const STATE: &str = "state";
/// What the agent runs on: the model it picks and how hard that model
/// thinks. The document is where both sides say it — a client that picks one
/// writes here, and the daemon reads it and makes the agent's `agent.json`
/// say so.
const CONFIG: &str = "config";
/// How many times, and since when, a boot has tried to resume the run its
/// document left busy: the circuit breaker over a run that kills the daemon
/// it resumes in. They live in the state map beside `run`, so a boot reads
/// them from the same document it reads the run from.
const RECOVERY_COUNT: &str = "recovery_count";
const RECOVERY_WINDOW_AT: &str = "recovery_window_at";
/// How long a window of recovery attempts lasts, and how many it allows
/// before the run is read as one that cannot be resumed.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

/// What a client or a source leaves in the inbox: the prompt it wrote, as
/// the content blocks it made of it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InboxItem {
    Prompt(Vec<ContentBlock>),
}

pub struct Conversation {
    doc: Arc<LoroDoc>,
    /// Where the document is kept, when it is: a copy read from a snapshot the
    /// daemon sent has none, and nothing on disk is its to write. One type for
    /// both, since what a copy does — read a place, walk the rows, take its
    /// inbox — is what the file-backed one does, and only the writing differs.
    dir: Option<PathBuf>,
    /// The subscription that drives persistence: every commit wakes the task
    /// that rewrites the snapshot. Held for the conversation's life; dropped
    /// with it, the watching stops.
    persist_watch: Option<loro::Subscription>,
    persist_tx: Option<tokio::sync::mpsc::UnboundedSender<PersistMsg>>,
    open: Arc<Mutex<Option<Open>>>,
}

impl Clone for Conversation {
    fn clone(&self) -> Self {
        Self {
            doc: self.doc.clone(),
            dir: self.dir.clone(),
            persist_watch: None,
            persist_tx: None,
            open: self.open.clone(),
        }
    }
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversation")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// The record being written, and the block of it that is streaming: the
/// containers themselves. A token is written into `block` without looking
/// anything up; a change of `kind` opens the next one.
#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub(crate) record: LoroMap,
    /// The block streaming, when one is; none between blocks.
    pub(crate) block: Option<LoroText>,
    /// What the open block is: `text` or `thinking`.
    pub(crate) kind: String,
    /// The tool call whose result the open record is, when it is one: a
    /// chunk of output is addressed to the call it names, and a chunk of any
    /// other call is not this record's to take.
    pub(crate) call: Option<String>,
}

/// A turn waiting in the conversation's inbox: what a client appended there
/// and the agent has yet to take in. Once the daemon has handed it over, the
/// entry is marked taken; once the agent takes it in, the entry leaves the
/// list and the turn is a record like any other.
///
/// What a client asks of the agent arrives here, and the role says what it
/// is: a user's words wait as a prompt, a tool's answer as the entry the
/// agent already knows how to take in. One list, since all of it is one
/// thing — a turn the agent has not read yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    /// The id the entry is known by, along every side: the id the take-in
    /// names, and the one a take-back removes.
    pub id: Uuid,
    /// What the entry is to the agent, and what it carries.
    pub role: Role,
    /// The blocks it carries.
    pub content: Vec<ContentBlock>,
    /// When it left its sender.
    pub sent_at: DateTime<Utc>,
    /// Who wrote it, as the record it becomes will say: a client names the
    /// machine it sits at, so a later reader — the agent, mostly — knows
    /// where the words came from. `None` is an entry no sender was kept for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<super::SenderInfo>,
    /// When the daemon handed the turn to the agent, if it has: an entry
    /// taken waits only for the take-in that turns it into a record, and a
    /// take-back no longer removes it. A rewind that undoes the mark brings
    /// the turn back to be sent.
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    /// A notice about work done elsewhere — a sub-agent's task ending — not
    /// words addressed to the agent: it waits for the next turn instead of
    /// waking an agent the user stopped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
}

/// The tool result an entry carries, when it is an answer.
impl InboxEntry {
    /// The result this entry is, when the agent is handed an answer rather
    /// than something said: the run settles the question its call names.
    pub fn answered(&self) -> Option<ToolResult> {
        self.content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        })
    }
}

/// Writes the document whole to its snapshot file: compressed on the way out,
/// staged beside the file it replaces, and renamed over it once complete — a
/// crash leaves either the old snapshot or the new one, never half of one.
pub fn write_snapshot_sync(doc: &LoroDoc, dir: &Path) -> Result<(), RideError> {
    doc.compact_change_store();
    let bytes = doc
        .export(ExportMode::Snapshot)
        .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))?;
    let staging = dir.join(format!("{SNAPSHOT}.staging"));
    std::fs::write(&staging, &bytes)?;
    std::fs::rename(&staging, dir.join(SNAPSHOT))?;
    Ok(())
}

enum PersistMsg {
    Immediate,
    Windowed,
    Flush(tokio::sync::oneshot::Sender<()>),
}

impl Conversation {
    pub fn open_snapshot(snapshot: &[u8]) -> Result<Self, RideError> {
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        Ok(Self {
            doc: Arc::new(doc),
            dir: None,
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        })
    }

    pub fn from_records(records: &[prompts::Model]) -> Result<Self, RideError> {
        let conversation = Self {
            doc: Arc::new(LoroDoc::new()),
            dir: None,
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        };
        for record in records {
            let (at, entry) = conversation.list(record)?;
            conversation.bind_result(record, &entry)?;
            conversation.count_spent(record)?;
            conversation.hold_open(at, entry)?;
            if record.state == super::State::Writing {
                conversation.mark_writing()?;
            }
        }
        conversation.doc.commit();
        Ok(conversation)
    }

    pub async fn open(dir: impl AsRef<Path>) -> Result<Self, RideError> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let doc = read_doc(&dir)?;
        let mut conversation = Self {
            doc: Arc::new(doc),
            dir: Some(dir),
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        };
        // Persistence wires to the document itself: every commit from here
        // schedules a snapshot rewrite, the stop_draft below included.
        conversation.start_persisting();
        // What a process that stopped mid-answer was writing is the record it
        // was writing into: the document keeps what it holds, and no longer
        // says a write is open — this process holds no handle on it, and the
        // next answer opens one of its own.
        if !conversation.doc.get_map(WRITING).is_empty() {
            conversation.stop_draft()?;
        }
        Ok(conversation)
    }

    pub fn snapshot(&self) -> Result<Vec<u8>, RideError> {
        self.doc
            .export(ExportMode::Snapshot)
            .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))
    }

    pub fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.doc.subscribe_root(Arc::new(move |_| wake()))
    }

    pub fn subscribe_state(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        let state = self.doc.get_map(STATE);
        self.doc.subscribe(&state.id(), Arc::new(move |_| wake()))
    }

    pub fn version_now(&self) -> loro::VersionVector {
        self.doc.oplog_vv()
    }

    pub fn updates_since(&self, vv: &loro::VersionVector) -> Vec<Vec<u8>> {
        let full = self.doc.oplog_vv();
        let mut pieces = Vec::new();
        for span in full.diff(vv).get_id_spans_left() {
            self.export_span(span, &mut pieces);
        }
        pieces
    }

    fn export_span(&self, span: loro::IdSpan, pieces: &mut Vec<Vec<u8>>) {
        let Ok(piece) = self
            .doc
            .export(loro::ExportMode::updates_in_range(std::slice::from_ref(
                &span,
            )))
        else {
            return;
        };
        if piece.is_empty() {
            return;
        }
        let counters = span.counter.end - span.counter.start;
        if piece.len() <= FRAME_BYTES || counters <= 1 {
            pieces.push(piece);
            return;
        }
        let mid = span.counter.start + counters / 2;
        self.export_span(
            loro::IdSpan::new(span.peer, span.counter.start, mid),
            pieces,
        );
        self.export_span(loro::IdSpan::new(span.peer, mid, span.counter.end), pieces);
    }

    pub fn document(&self) -> Arc<LoroDoc> {
        self.doc.clone()
    }

    pub fn shares_document(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.doc, &other.doc)
    }

    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.doc) as usize as u64
    }

    pub async fn apply_remote(&self, update: &[u8]) -> Result<(), RideError> {
        self.doc.import(update).map_err(corrupt)?;
        Ok(())
    }

    fn start_persisting(&mut self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let waking = tx.clone();
        let watch = self.doc.subscribe_root(Arc::new(move |event| {
            let streaming = event
                .events
                .iter()
                .all(|diff| matches!(diff.diff, loro::event::Diff::Text(_)));
            let _ = waking.send(if streaming {
                PersistMsg::Windowed
            } else {
                PersistMsg::Immediate
            });
        }));
        self.persist_watch = Some(watch);
        self.persist_tx = Some(tx);
        let doc = self.doc.clone();
        ride_std_core::rt::spawn(async move {
            let mut dirty = false;
            let mut written: Option<Instant> = None;
            let mut immediate: Option<Instant> = None;
            let mut flushes: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
            loop {
                let due = (dirty && flushes.is_empty()).then(|| {
                    let windowed = written.map_or_else(Instant::now, |at| at + SNAPSHOT_WINDOW);
                    immediate.map_or(windowed, |at| (at + SNAPSHOT_WINDOW / 4).min(windowed))
                });
                let write_now = tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(first) => {
                            for m in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                                match m {
                                    PersistMsg::Immediate => {
                                        dirty = true;
                                        immediate.get_or_insert(Instant::now());
                                    }
                                    PersistMsg::Windowed => dirty = true,
                                    PersistMsg::Flush(done) => flushes.push(done),
                                }
                            }
                            !flushes.is_empty()
                        }
                        None => break,
                    },
                    _ = async {
                        let wait = due
                            .unwrap_or_else(Instant::now)
                            .saturating_duration_since(Instant::now());
                        sleep(wait).await;
                    }, if due.is_some() => true,
                };
                if !write_now {
                    continue;
                }
                if dirty {
                    dirty = false;
                    match write_snapshot_sync(&doc, &dir) {
                        Ok(()) => written = Some(Instant::now()),
                        Err(RideError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                            break;
                        }
                        Err(err) => {
                            eprintln!("warning: a conversation snapshot write failed: {err}");
                            dirty = true;
                        }
                    }
                    immediate = None;
                }
                for done in flushes.drain(..) {
                    let _ = done.send(());
                }
            }
        });
    }

    pub async fn persisted(&self) {
        let Some(tx) = &self.persist_tx else {
            return;
        };
        let (done, wait) = tokio::sync::oneshot::channel();
        if tx.send(PersistMsg::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }

    fn open_map(&self) -> Option<LoroMap> {
        self.open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|open| open.record.clone())
    }

    pub async fn set_persona(
        &self,
        state: &ride_std_core::persona::PersonaState,
    ) -> Result<(), RideError> {
        self.put_root(PERSONA_STATE, &serde_json::to_value(state)?)?;
        self.doc.commit();
        Ok(())
    }

    pub fn persona(&self) -> Option<ride_std_core::persona::PersonaState> {
        persona_of(&self.doc)
    }

    /// Whether the conversation kept under `home` holds a run a dead process
    /// left busy: a check a boot makes over the snapshot as it stands, to
    /// find what to reopen without opening it. Nothing is locked, nothing is
    /// persisted, and a conversation with no snapshot — or one whose state is
    /// anything but a busy one — is not one to recover.
    pub fn needs_recovery_on_disk(home: &Path) -> bool {
        let Ok(doc) = read_doc(&crate::history::History::conversation(home)) else {
            return false;
        };
        matches!(
            string_at(&doc.get_map(STATE), "run").as_deref(),
            Some("answering" | "compacting")
        )
    }
}

pub fn read_doc(dir: &Path) -> Result<LoroDoc, RideError> {
    let doc = LoroDoc::new();
    match std::fs::read(dir.join(SNAPSHOT)) {
        Ok(bytes) => {
            doc.import(&bytes)
                .map_err(|err| RideError::Corrupt(format!("conversation snapshot: {err}")))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(doc)
}

pub fn corrupt(err: loro::LoroError) -> RideError {
    RideError::Corrupt(format!("conversation: {err}"))
}

pub fn persona_of(doc: &LoroDoc) -> Option<ride_std_core::persona::PersonaState> {
    let map = doc.get_map(PERSONA_STATE);
    if map.is_empty() {
        return None;
    }
    serde_json::from_value(serde_json::Value::from(map.get_deep_value())).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of its own under the system's temp root, taken away with
    /// the test that used it.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let dir =
                std::env::temp_dir().join(format!("ride-recovery-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a scratch directory");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A conversation kept under `home` whose state says `status`: exactly
    /// what a boot reads off the snapshot a dead process left.
    fn kept_saying(home: &Path, status: ride_std_core::engine::Status) {
        let conversation = Conversation::from_records(&[]).expect("a conversation");
        conversation
            .set_state(&status)
            .expect("the state is written");
        let snapshot = conversation.snapshot().expect("the snapshot");
        let dir = crate::history::History::conversation(home);
        std::fs::create_dir_all(&dir).expect("the directory");
        std::fs::write(dir.join(SNAPSHOT), snapshot).expect("the file");
    }

    #[test]
    fn a_run_a_dead_process_left_busy_is_one_to_recover() {
        for status in [
            ride_std_core::engine::Status::Answering,
            ride_std_core::engine::Status::Compacting,
        ] {
            let home = Scratch::new();
            kept_saying(home.path(), status.clone());
            assert!(
                Conversation::needs_recovery_on_disk(home.path()),
                "{status:?} is a run to recover"
            );
        }
    }

    #[test]
    fn a_run_that_ended_is_not_one_to_recover() {
        for status in [
            ride_std_core::engine::Status::Idle,
            ride_std_core::engine::Status::Interrupted,
        ] {
            let home = Scratch::new();
            kept_saying(home.path(), status.clone());
            assert!(
                !Conversation::needs_recovery_on_disk(home.path()),
                "{status:?} is no run to recover"
            );
        }
    }

    #[test]
    fn a_conversation_nothing_was_kept_for_is_not_one_to_recover() {
        let home = Scratch::new();
        assert!(!Conversation::needs_recovery_on_disk(home.path()));
    }
}
