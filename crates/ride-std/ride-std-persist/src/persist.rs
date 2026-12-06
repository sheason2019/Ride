//! Debounced background SQLite flusher (`conversation.db`), state-only recovery
//! probe, and clean `.db` backup/import helpers.

use crate::conversation::ConversationStore;
use crate::db::{DB_FILE, DbConn};
use crate::network::sleep;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// How long a change waits before flushing dirty rows to `conversation.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistPolicy {
    pub window: Duration,
    pub cap: Duration,
    pub immediate_divisor: Option<u32>,
    pub max_wait: Option<Duration>,
}

impl PersistPolicy {
    pub const fn server() -> Self {
        Self {
            window: Duration::from_secs(1),
            cap: Duration::from_secs(10),
            immediate_divisor: Some(4),
            max_wait: None,
        }
    }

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

/// Handle to one document's background SQLite flusher. Dropping the last clone
/// closes the channel and stops the writer loop.
pub struct Persister {
    tx: UnboundedSender<PersistMsg>,
}

/// Where a conversation's database lives: `<home>/conversation/`.
pub fn conversation_dir(home: &Path) -> PathBuf {
    home.join("conversation")
}

/// Full path to the per-agent or per-cache SQLite file (`conversation.db`).
pub fn db_path(home: &Path) -> PathBuf {
    conversation_dir(home).join(DB_FILE)
}

pub fn import_snapshot(home: &Path, source: &Path) -> Result<(), String> {
    let src = DbConn::validate_source_db(source)?;
    let dir = conversation_dir(home);
    std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    src.backup_to(&db_path(home))
        .map_err(|err| format!("{}: {err}", dir.display()))
}

pub fn needs_recovery_on_disk(home: &Path) -> bool {
    DbConn::read_state_only(&db_path(home)).is_some_and(|status| status.is_busy())
}

pub(crate) fn start_persisting_with(
    store: Arc<Mutex<ConversationStore>>,
    policy: PersistPolicy,
) -> Persister {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut dirty = false;
        let mut written: Option<Instant> = None;
        let mut immediate: Option<Instant> = None;
        let mut opened: Option<Instant> = None;
        let mut flushes: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
        let mut spent = Duration::ZERO;
        loop {
            let window = policy.window.max((spent * 4).min(policy.cap));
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
            if dirty {
                dirty = false;
                let started = Instant::now();
                let flushed = {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    guard.flush_dirty()
                };
                match flushed {
                    Ok(()) => {
                        spent = started.elapsed();
                        written = Some(Instant::now());
                    }
                    Err(err) => {
                        eprintln!("warning: a conversation sqlite write failed: {err}");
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
    Persister { tx }
}

impl Persister {
    pub fn mark(&self, streaming: bool) {
        let msg = if streaming {
            PersistMsg::Windowed
        } else {
            PersistMsg::Immediate
        };
        let _ = self.tx.send(msg);
    }

    pub async fn persisted(&self) {
        let (done, wait) = tokio::sync::oneshot::channel();
        if self.tx.send(PersistMsg::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Conversation;
    use crate::ride::std_agent::events::StatusChangedEvent;
    use crate::types::Status;

    fn temp_home(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ride-persist-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp home");
        dir
    }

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
    fn a_file_that_is_not_a_conversation_is_refused() {
        let home = temp_home("bad");
        let source = home.join("not_a_snapshot.db");
        std::fs::write(&source, b"not-sqlite").expect("source");
        let err = import_snapshot(&home, &source).expect_err("garbage must be refused");
        assert!(err.contains("conversation snapshot"), "{err}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_snapshot_imports_whole_without_opening_a_conversation() {
        let src_home = temp_home("export-src");
        let dst_home = temp_home("export-dst");
        let conv = Conversation::open(&db_path(&src_home)).expect("open src");
        conv.project(crate::channels::AgentEvent::StatusChanged(
            StatusChangedEvent {
                agent_id: "a".into(),
                status: Status::Idle,
                inbox_id: None,
            },
        ));
        let expected_epoch = conv.read(|d| {
            d.flush_dirty().expect("flush");
            d.meta.epoch.clone()
        });
        let source = src_home.join("export.db");
        conv.backup_to(&source).expect("export backup");
        drop(conv);

        import_snapshot(&dst_home, &source).expect("import succeeds");
        let loaded = Conversation::open(&db_path(&dst_home)).expect("reads back");
        loaded.read(|d| {
            assert_eq!(d.meta.state, Some(Status::Idle));
            assert_eq!(d.meta.epoch, expected_epoch);
        });
        let _ = std::fs::remove_dir_all(&src_home);
        let _ = std::fs::remove_dir_all(&dst_home);
    }
}
