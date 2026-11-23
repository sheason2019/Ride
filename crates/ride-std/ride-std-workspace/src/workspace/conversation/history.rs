//! An agent's history as it is kept: its conversation, one Loro document per
//! agent under the agent's own directory, and the debounced writer that keeps
//! the snapshot on disk. The document is the whole truth — there is no head
//! pointing at it, so a rewind ends it at a record and a fork copies what it
//! holds up to one. The file is only its durable shadow.
//!
//! Persistence lives here, in the workspace, not in the in-memory document:
//! a client's replica holds a conversation with no directory and writes
//! nothing. [`Persister`] is shared by every clone of a history, so taking a
//! clone and awaiting `persisted` waits on the same writer, and the watch and
//! its task stop when the last clone goes away.

use crate::platform::rt::{sleep, spawn};
use crate::workspace::error::RideError;
use chrono::{DateTime, Utc};
use ride_std_conversation::store::model::prompts;
use ride_std_conversation::{Conversation, State};
use ride_std_core::types::Extra;
use serde::{Deserialize, Serialize};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

const SNAPSHOT: &str = "snapshot.loro";
/// How long a change waits for the snapshot that carries it: changes inside
/// the window share one write — a stream writing a token at a time is one
/// write a window, not one a token — and the write that closes the window
/// takes every change inside it. A crash loses at most the window.
const SNAPSHOT_WINDOW: Duration = Duration::from_secs(1);
/// How long a snapshot may be given away to if writing the last one took a
/// while: the window grows to several times that cost, so a conversation of
/// tens of megabytes does not spend the single wasm thread writing itself
/// back out as fast as it changes. An explicit flush never waits on it.
const SNAPSHOT_WINDOW_CAP: Duration = Duration::from_secs(10);

/// One record as it is read back: the words kept of it, in slices a caller can
/// page through, and where it stands between its neighbours.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRead {
    pub record: Uuid,
    pub at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
    pub state: State,
    pub parent: Option<Uuid>,
    pub next: Option<Uuid>,
    /// Unicode character slice of the stored prompt's JSON. A partial slice
    /// may not itself be valid JSON; follow next_offset to continue.
    pub content: String,
    pub offset: usize,
    pub total_chars: usize,
    pub next_offset: Option<usize>,
}

enum PersistMsg {
    Immediate,
    Windowed,
    Flush(tokio::sync::oneshot::Sender<()>),
}

/// The watch and the write channel, shared by every clone of one history.
/// Dropping the last one drops the subscription and closes the channel, which
/// ends the background writer.
struct Persister {
    _watch: loro::Subscription,
    tx: UnboundedSender<PersistMsg>,
}

/// Writes the document whole to its snapshot file: staged beside the file it
/// replaces, and renamed over it once complete — a crash leaves either the
/// old snapshot or the new one, never half of one. `compact` folds the change
/// store first: a long conversation's pile of small ops is what makes an
/// export expensive, so the explicit flushes compact and the debounced writes
/// of a stream do not, since they would only fold what the next token adds.
fn write_snapshot_sync(doc: &loro::LoroDoc, dir: &Path, compact: bool) -> Result<(), RideError> {
    use loro::ExportMode;
    if compact {
        doc.compact_change_store();
    }
    let bytes = doc
        .export(ExportMode::Snapshot)
        .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))?;
    let staging = dir.join(format!("{SNAPSHOT}.staging"));
    std::fs::write(&staging, &bytes)?;
    std::fs::rename(&staging, dir.join(SNAPSHOT))?;
    Ok(())
}

/// Reads the snapshot under `dir` as a document, or a fresh empty one when
/// there is no file yet.
fn read_doc(dir: &Path) -> Result<loro::LoroDoc, RideError> {
    let doc = loro::LoroDoc::new();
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

/// The history of one agent.
#[derive(Clone)]
pub struct History {
    agent_id: String,
    conversation: Conversation,
    /// Shared by every clone: one watch, one writer, one flush channel.
    persister: Option<Arc<Persister>>,
}

impl Deref for History {
    type Target = Conversation;

    fn deref(&self) -> &Self::Target {
        &self.conversation
    }
}

impl History {
    /// A history over in-memory records, for tests and imports that have no
    /// directory yet: no file, no watch, no writer.
    pub fn from_records(agent_id: &str, records: &[prompts::Model]) -> Result<Self, RideError> {
        Ok(Self {
            agent_id: agent_id.to_string(),
            conversation: Conversation::from_records(records)?,
            persister: None,
        })
    }

    /// The directory an agent's conversation is kept in, inside its own
    /// directory.
    pub fn conversation(home: &Path) -> PathBuf {
        home.join("conversation")
    }

    /// Opens agent `agent_id`'s history, kept under `home`, or an empty one
    /// if it has none yet, and starts the debounced writer over its document.
    pub async fn open(home: &Path, agent_id: &str) -> Result<Self, RideError> {
        let dir = Self::conversation(home);
        std::fs::create_dir_all(&dir)?;
        let doc = read_doc(&dir)?;
        let conversation = Conversation::from_doc(doc);
        let persister = Self::start_persisting(conversation.document(), dir);
        // The watch is attached before this cleanup, so the commit that drops
        // a dead process's leftover draft is scheduled for the snapshot too.
        conversation.clear_writing()?;
        Ok(Self {
            agent_id: agent_id.to_string(),
            conversation,
            persister: Some(Arc::new(persister)),
        })
    }

    /// Watches the document and drains snapshot writes off the runtime: a
    /// streaming token only marks the write dirty, and the window closes it.
    fn start_persisting(doc: Arc<loro::LoroDoc>, dir: PathBuf) -> Persister {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let waking = tx.clone();
        let watch = doc.subscribe_root(Arc::new(move |event| {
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
        spawn(async move {
            let mut dirty = false;
            let mut written: Option<Instant> = None;
            let mut immediate: Option<Instant> = None;
            let mut flushes: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
            // How long the last snapshot took to write. Both waits below are
            // measured in it, so a conversation whose snapshot costs a second
            // is not rewritten every second on top of the turn writing it.
            let mut spent = Duration::ZERO;
            loop {
                let window = SNAPSHOT_WINDOW.max((spent * 4).min(SNAPSHOT_WINDOW_CAP));
                // A record-shaped change is written soon, but never sooner
                // than the cost of the write it follows: a conversation of
                // tens of megabytes breathing for `2 × spent` between snapshots
                // still spends at most a third of the thread on them.
                let immediate_wait =
                    (SNAPSHOT_WINDOW / 4).max((spent * 2).min(SNAPSHOT_WINDOW_CAP));
                let due = (dirty && flushes.is_empty()).then(|| {
                    let windowed = written.map_or_else(Instant::now, |at| at + window);
                    immediate.map_or(windowed, |at| (at + immediate_wait).min(windowed))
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
                // A flush is a caller waiting on the file: it compacts and it
                // lands now. A debounced write of a stream does neither.
                let flushed = !flushes.is_empty();
                if dirty {
                    dirty = false;
                    let started = Instant::now();
                    match write_snapshot_sync(&doc, &dir, flushed) {
                        Ok(()) => {
                            spent = started.elapsed();
                            written = Some(Instant::now());
                        }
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
        Persister { _watch: watch, tx }
    }

    /// Writes `snapshot` as the whole conversation kept under `home`: what an
    /// import of an agent leaves, its self included.
    pub async fn write_snapshot(home: &Path, snapshot: &[u8]) -> Result<(), RideError> {
        let dir = Self::conversation(home);
        std::fs::create_dir_all(&dir)?;
        let doc = loro::LoroDoc::new();
        doc.import(snapshot)
            .map_err(|err| RideError::Corrupt(format!("conversation snapshot: {err}")))?;
        write_snapshot_sync(&doc, &dir, false)
    }

    /// Waits for every change so far to reach the snapshot file. Shared with
    /// every clone, so a clone taken before a write still waits on it.
    pub async fn persisted(&self) {
        let Some(tx) = self.persister.as_ref().map(|p| &p.tx) else {
            return;
        };
        let (done, wait) = tokio::sync::oneshot::channel();
        if tx.send(PersistMsg::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }

    /// Whether the conversation kept under `home` holds a run a dead process
    /// left busy: a check a boot makes over the snapshot as it stands, to
    /// find what to reopen without opening it.
    pub fn needs_recovery_on_disk(home: &Path) -> bool {
        let Ok(doc) = read_doc(&Self::conversation(home)) else {
            return false;
        };
        Conversation::from_doc(doc)
            .state()
            .is_some_and(|status| status.is_busy())
    }

    /// The whole conversation as a document, history and all: what a client
    /// that holds none reads.
    pub async fn snapshot(&self) -> Result<Vec<u8>, RideError> {
        self.conversation.snapshot()
    }

    /// Takes the message `id` out of the conversation's inbox, without
    /// waiting: what the take-in of it brings.
    pub fn inbox_taken(&self, id: &str) {
        if let Err(err) = self.conversation.inbox_remove(id) {
            eprintln!(
                "warning: agent {} could not take an inbox entry out: {err}",
                self.agent_id
            );
        }
    }

    /// At most `limit` records of the conversation, oldest first: those just
    /// before `before`, or the last ones without it.
    pub async fn page(
        &self,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<prompts::Model>, RideError> {
        let entries = self.conversation.entries();
        let end = match before {
            Some(record) => entries
                .iter()
                .position(|entry| entry.id == record)
                .ok_or_else(|| self.unknown(record))?,
            None => entries.len(),
        };
        let start = end.saturating_sub(limit as usize);
        Ok(entries[start..end].to_vec())
    }

    /// The record `record` as it is kept, characters `offset..` of it up to
    /// `max_chars`: the whole of what was said, compaction included, rather
    /// than what a summary of it claims.
    pub async fn read_record(
        &self,
        record: Uuid,
        offset: usize,
        max_chars: usize,
    ) -> Result<RecordRead, RideError> {
        let entries = self.entries();
        let at = entries
            .iter()
            .position(|entry| entry.id == record)
            .ok_or_else(|| self.unknown(record))?;
        let original = &entries[at];
        let text = serde_json::to_string(&original.prompt)?;
        let total_chars = text.chars().count();
        if offset > total_chars {
            return Err(RideError::Usage {
                usage: "audit: offset must not exceed total_chars".into(),
            });
        }
        let content: String = text
            .chars()
            .skip(offset)
            .take(max_chars.clamp(1, 8000))
            .collect();
        let end = offset + content.chars().count();
        Ok(RecordRead {
            record,
            at: original.created_at,
            extra: original.extra().clone(),
            state: original.state,
            parent: entries[..at].last().map(|entry| entry.id),
            next: entries.get(at + 1).map(|entry| entry.id),
            content,
            offset,
            total_chars,
            next_offset: (end < total_chars).then_some(end),
        })
    }

    /// What the agent goes on from: its last summary, the tail that summary
    /// kept, then everything written after it, oldest first. The document
    /// finds that boundary from metadata alone, so the records folded away
    /// are never decoded.
    pub async fn context(&self) -> Result<Vec<prompts::Model>, RideError> {
        Ok(self.conversation.context_entries())
    }

    /// The record the conversation physically ends at, in one read: the row a
    /// new record follows, whether or not a summary kept it in context.
    pub fn last_id(&self) -> Option<Uuid> {
        let at = self.conversation.row_count().checked_sub(1)?;
        self.conversation.record_at(at).map(|record| record.id)
    }

    /// When the conversation physically ends, in one read.
    pub fn last_created_at(&self) -> Option<DateTime<Utc>> {
        let at = self.conversation.row_count().checked_sub(1)?;
        self.conversation
            .record_at(at)
            .map(|record| record.created_at)
    }

    /// Adds `record` and makes it the conversation's end.
    pub async fn insert(&self, record: prompts::Model) -> Result<(), RideError> {
        self.conversation.append(&record)
    }

    /// Writes `record`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub async fn rewrite(&self, record: prompts::Model) -> Result<(), RideError> {
        self.conversation.rewrite(&record)
    }

    /// The record the conversation ends at.
    pub fn unknown(&self, record: Uuid) -> RideError {
        RideError::UnknownRecord {
            agent_id: self.agent_id.clone(),
            id: record,
        }
    }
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
        let dir = History::conversation(home);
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
                History::needs_recovery_on_disk(home.path()),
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
                !History::needs_recovery_on_disk(home.path()),
                "{status:?} is no run to recover"
            );
        }
    }

    #[test]
    fn a_conversation_nothing_was_kept_for_is_not_one_to_recover() {
        let home = Scratch::new();
        assert!(!History::needs_recovery_on_disk(home.path()));
    }
}
