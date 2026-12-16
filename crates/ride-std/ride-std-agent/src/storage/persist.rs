//! Debounced background SQLite flusher (`conversation.db`) for Center.

use super::conversation::ConversationStore;
use super::db::{DB_FILE, DbConn};
use super::types::status_is_busy;
use crate::network::sleep;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistPolicy {
    pub window: Duration,
    pub cap: Duration,
    pub immediate_divisor: Option<u32>,
}

impl PersistPolicy {
    pub const fn server() -> Self {
        Self {
            window: Duration::from_secs(1),
            cap: Duration::from_secs(10),
            immediate_divisor: Some(4),
        }
    }
}

enum PersistMsg {
    Immediate,
    Windowed,
    Flush(tokio::sync::oneshot::Sender<()>),
}

pub struct Persister {
    tx: UnboundedSender<PersistMsg>,
}

pub fn conversation_dir(home: &Path) -> PathBuf {
    home.join("conversation")
}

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
    DbConn::read_state_only(&db_path(home)).is_some_and(|status| status_is_busy(&status))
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
