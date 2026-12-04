//! Keeping a document where the next open finds it: the snapshot file, staged
//! beside the file it replaces and renamed over it once complete — a crash
//! leaves either the old snapshot or the new one, never half of one.
//!
//! A change waits for the snapshot that carries it, and changes inside the
//! window share one write: a stream writing a token at a time is one write a
//! window, not one a token. An explicit flush never waits on the window, which
//! is what a settle, a teardown and an export each take.

use crate::doc::Conversation;
use crate::network::sleep;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub const SNAPSHOT: &str = "snapshot.loro";

/// How long a change waits for the snapshot that carries it, and how far that
/// wait may stretch: a daemon's snapshot is the conversation itself, a
/// client's is a cache of one it can pull again, and the two are worth
/// different latencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistPolicy {
    /// How long a change waits for the snapshot that carries it. A crash loses
    /// at most the window.
    pub window: Duration,
    /// How far the window may stretch when writing the last snapshot took a
    /// while: a conversation of tens of megabytes does not spend the single
    /// wasm thread rewriting itself back out as fast as it changes.
    pub cap: Duration,
    /// The divisor of `window` a record-shaped change waits, when a writer
    /// wants one: a settled row lands sooner than the stream that filled it.
    pub immediate_divisor: Option<u32>,
    /// The longest a stream of changes may hold the window back, when a writer
    /// wants one: a run that never pauses must not hold the snapshot forever.
    pub max_wait: Option<Duration>,
}

impl PersistPolicy {
    /// The daemon's: the snapshot is the conversation, so a change lands
    /// within a second and a settled row within a quarter of one.
    pub const fn server() -> Self {
        Self {
            window: Duration::from_secs(1),
            cap: Duration::from_secs(10),
            immediate_divisor: Some(4),
            max_wait: None,
        }
    }

    /// A client's: the snapshot is a cache of what the daemon holds, and a
    /// stream of tokens is not worth rewriting it for — three seconds, thirty
    /// at most, and never more than fifteen past the change that opened them.
    pub const fn client() -> Self {
        Self {
            window: Duration::from_secs(3),
            cap: Duration::from_secs(30),
            immediate_divisor: None,
            max_wait: Some(Duration::from_secs(15)),
        }
    }
}

enum PersistMsg {
    Immediate,
    Windowed,
    Flush(tokio::sync::oneshot::Sender<()>),
}

/// The watch and the write channel, shared by every clone of one document's
/// persistence. Dropping the last one drops the subscription and closes the
/// channel, which ends the background writer.
pub struct Persister {
    _watch: loro::Subscription,
    tx: UnboundedSender<PersistMsg>,
}

/// Where a conversation's snapshot lives: `conversation/snapshot.loro` under
/// the owner's own directory.
pub fn conversation_dir(home: &Path) -> PathBuf {
    home.join("conversation")
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let staging = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&staging, bytes)?;
    std::fs::rename(&staging, path)?;
    Ok(())
}

/// Writes the document whole to `dir`'s snapshot: staged beside the file it
/// replaces, and renamed over it once complete. `compact` folds the change
/// store first — a long conversation's pile of small ops is what makes an
/// export expensive, so explicit flushes compact and the debounced writes of a
/// stream do not, since they would only fold what the next token adds.
pub fn write_snapshot_sync(
    doc: &loro::LoroDoc,
    dir: &Path,
    compact: bool,
) -> Result<(), std::io::Error> {
    use loro::ExportMode;
    if compact {
        doc.compact_change_store();
    }
    let bytes = match doc.export(ExportMode::Snapshot) {
        Ok(bytes) => bytes,
        Err(err) => {
            return Err(std::io::Error::other(format!("conversation export: {err}")));
        }
    };
    write_atomic(&dir.join(SNAPSHOT), &bytes)
}

/// Reads the snapshot under `dir` as a document, or a fresh empty one when
/// there is no file yet.
pub fn read_doc(dir: &Path) -> Result<loro::LoroDoc, String> {
    let doc = loro::LoroDoc::new();
    match std::fs::read(dir.join(SNAPSHOT)) {
        Ok(bytes) => {
            doc.import(&bytes)
                .map_err(|err| format!("conversation snapshot: {err}"))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }
    Ok(doc)
}

/// Starts the debounced writer over `doc`, kept under `dir`. Every clone of a
/// conversation shares the one writer, so a clone taken before a write still
/// waits on it.
pub fn start_persisting(doc: Arc<loro::LoroDoc>, dir: PathBuf) -> Persister {
    start_persisting_with(doc, dir, PersistPolicy::server())
}

/// Starts the debounced writer over `doc` under `dir`, waiting the way
/// `policy` says: a daemon's snapshot is the conversation, a client's is a
/// cache of one.
pub fn start_persisting_with(
    doc: Arc<loro::LoroDoc>,
    dir: PathBuf,
    policy: PersistPolicy,
) -> Persister {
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
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut dirty = false;
        let mut written: Option<Instant> = None;
        let mut immediate: Option<Instant> = None;
        // The first move of the wait the document is in: a stream of tokens
        // keeps pushing the window back, so this is what holds it to
        // `policy.max_wait`.
        let mut opened: Option<Instant> = None;
        let mut flushes: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
        // How long the last snapshot took to write. Both waits below are
        // measured in it, so a conversation whose snapshot costs a second is
        // not rewritten every second on top of the turn writing it.
        let mut spent = Duration::ZERO;
        loop {
            let window = policy.window.max((spent * 4).min(policy.cap));
            // A record-shaped change is written soon, but never sooner than
            // the cost of the write it follows: a conversation of tens of
            // megabytes breathing for `2 × spent` between snapshots still
            // spends at most a third of the thread on them.
            let due = (dirty && flushes.is_empty()).then(|| {
                let mut at = written.map_or_else(Instant::now, |at| at + window);
                if let (Some(divisor), Some(immediate)) = (policy.immediate_divisor, immediate) {
                    let soon = (policy.window / divisor).max((spent * 2).min(policy.cap));
                    at = at.min(immediate + soon);
                }
                if let (Some(max_wait), Some(opened)) = (policy.max_wait, opened) {
                    at = at.min(opened + max_wait);
                }
                at
            });
            let write_now = tokio::select! {
                msg = rx.recv() => match msg {
                    Some(first) => {
                        for m in std::iter::once(first)
                            .chain(std::iter::from_fn(|| rx.try_recv().ok()))
                        {
                            match m {
                                PersistMsg::Immediate => {
                                    dirty = true;
                                    immediate.get_or_insert(Instant::now());
                                }
                                PersistMsg::Windowed => dirty = true,
                                PersistMsg::Flush(done) => flushes.push(done),
                            }
                        }
                        if dirty {
                            opened.get_or_insert(Instant::now());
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
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                    Err(err) => {
                        eprintln!("warning: a conversation snapshot write failed: {err}");
                        dirty = true;
                    }
                }
                immediate = None;
                opened = None;
            }
            for done in flushes.drain(..) {
                let _ = done.send(());
            }
        }
    }));
    Persister { _watch: watch, tx }
}

impl Persister {
    /// Waits for every change so far to reach the snapshot file.
    pub async fn persisted(&self) {
        let (done, wait) = tokio::sync::oneshot::channel();
        if self.tx.send(PersistMsg::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }
}

/// Reads the snapshot at `path` as a document, refusing one that is not a
/// conversation: an import lands a bundle's conversation whole, and a file
/// that does not import must be refused before it replaces what is there.
pub fn read_snapshot(path: &Path) -> Result<loro::LoroDoc, String> {
    let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let doc = loro::LoroDoc::new();
    doc.import(&bytes)
        .map_err(|err| format!("conversation snapshot: {err}"))?;
    Ok(doc)
}

/// Lands the conversation kept at `source` as `home`'s: read and validated
/// first, then written atomically over whatever `home` held. Nothing has to be
/// open to import: a bundle's conversation arrives before any turn did.
pub fn import_snapshot(home: &Path, source: &Path) -> Result<(), String> {
    let doc = read_snapshot(source)?;
    doc.commit();
    let dir = conversation_dir(home);
    write_snapshot_sync(&doc, &dir, false).map_err(|err| format!("{}: {err}", dir.display()))
}

/// Whether the conversation kept under `home` holds a run a dead process left
/// busy: a check a boot makes over the snapshot as it stands, to find what to
/// reopen without opening it.
pub fn needs_recovery_on_disk(home: &Path) -> bool {
    let Ok(doc) = read_doc(&conversation_dir(home)) else {
        return false;
    };
    Conversation::from_doc(doc)
        .state()
        .is_some_and(|status| status.is_busy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_waits_a_second_and_a_client_three() {
        let server = PersistPolicy::server();
        assert_eq!(server.window, Duration::from_secs(1));
        assert_eq!(server.cap, Duration::from_secs(10));
        assert_eq!(server.immediate_divisor, Some(4));
        assert_eq!(server.max_wait, None);

        let client = PersistPolicy::client();
        assert_eq!(client.window, Duration::from_secs(3));
        assert_eq!(client.cap, Duration::from_secs(30));
        assert_eq!(client.immediate_divisor, None);
        assert_eq!(client.max_wait, Some(Duration::from_secs(15)));
    }

    #[test]
    fn the_waits_a_policy_keeps_never_shrink_below_its_window() {
        let server = PersistPolicy::server();
        let client = PersistPolicy::client();
        assert!(
            client.window > server.window,
            "a cache may lag a conversation"
        );
        assert!(client.cap > server.cap);
        assert_eq!(
            client.max_wait.expect("a client is held to one"),
            client.cap / 2
        );
    }

    #[test]
    fn a_snapshot_imports_whole_without_opening_a_conversation() {
        let dir = std::env::temp_dir().join(format!("persist-import-{}", uuid::Uuid::new_v4()));
        let home = dir.join("home");
        let written = dir.join("bundle").join(SNAPSHOT);
        std::fs::create_dir_all(written.parent().expect("a directory")).expect("a directory");

        let source = Conversation::from_doc(loro::LoroDoc::new());
        source
            .set_state(&crate::types::Status::Interrupted)
            .expect("a state");
        std::fs::write(&written, source.snapshot().expect("a snapshot")).expect("a snapshot");

        import_snapshot(&home, &written).expect("the import lands");
        let landed = read_snapshot(&conversation_dir(&home).join(SNAPSHOT)).expect("a snapshot");
        assert_eq!(
            Conversation::from_doc(landed).state(),
            Some(crate::types::Status::Interrupted)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_a_conversation_is_refused() {
        let dir = std::env::temp_dir().join(format!("persist-refuse-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let bogus = dir.join("bogus.loro");
        std::fs::write(&bogus, b"not a conversation").expect("a file");
        assert!(read_snapshot(&bogus).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
