//! Keeping a conversation where the next open finds it: `snapshot.json`
//! written atomically via temp-file + rename, debounced during streaming.

use crate::conversation::ConversationData;
use crate::network::sleep;
use crate::types::Status;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub const SNAPSHOT: &str = "snapshot.json";

/// How long a change waits for the snapshot that carries it, and how far that
/// wait may stretch: a daemon's snapshot is the conversation itself, a
/// client's is a cache of one it can pull again, and the two are worth
/// different latencies.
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

/// Handle to one document's background snapshot writer. Dropping the last
/// clone closes the channel and stops the writer loop.
pub struct Persister {
    tx: UnboundedSender<PersistMsg>,
}

/// Where a conversation's snapshot lives: `conversation/snapshot.json` under
/// the owner's directory.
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

pub fn write_snapshot_sync(
    data: &Arc<Mutex<ConversationData>>,
    dir: &Path,
) -> Result<(), std::io::Error> {
    let bytes = {
        let guard = data.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::to_vec(&*guard)
            .map_err(|err| std::io::Error::other(format!("conversation export: {err}")))?
    };
    write_atomic(&dir.join(SNAPSHOT), &bytes)
}

/// Reads the snapshot under `dir`, or returns a fresh empty document when none
/// exists yet.
pub fn read_data(dir: &Path) -> Result<ConversationData, String> {
    match std::fs::read(dir.join(SNAPSHOT)) {
        Ok(bytes) => {
            let mut data: ConversationData = serde_json::from_slice(&bytes)
                .map_err(|err| format!("conversation snapshot: {err}"))?;
            data.ensure_invariants();
            Ok(data)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(ConversationData::new()),
        Err(err) => Err(err.to_string()),
    }
}

/// Reads and validates a snapshot file strictly (refuses missing or malformed files).
pub fn read_snapshot(path: &Path) -> Result<ConversationData, String> {
    let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let mut data: ConversationData =
        serde_json::from_slice(&bytes).map_err(|err| format!("conversation snapshot: {err}"))?;
    data.ensure_invariants();
    Ok(data)
}

pub fn import_snapshot(home: &Path, source: &Path) -> Result<(), String> {
    let data = read_snapshot(source)?;
    let bytes = serde_json::to_vec(&data).map_err(|err| format!("conversation export: {err}"))?;
    let dir = conversation_dir(home);
    write_atomic(&dir.join(SNAPSHOT), &bytes).map_err(|err| format!("{}: {err}", dir.display()))
}

pub fn needs_recovery_on_disk(home: &Path) -> bool {
    let Ok(data) = read_data(&conversation_dir(home)) else {
        return false;
    };
    data.state.as_ref().is_some_and(Status::is_busy)
}

pub fn start_persisting_with(
    data: Arc<Mutex<ConversationData>>,
    dir: PathBuf,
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
                match write_snapshot_sync(&data, &dir) {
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
    use crate::ride::std_agent::events::StatusChangedEvent;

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
        let source = home.join("not_a_snapshot.json");
        std::fs::write(&source, b"not-json").expect("source");
        let err = import_snapshot(&home, &source).expect_err("garbage must be refused");
        assert!(err.contains("conversation snapshot"), "{err}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_snapshot_imports_whole_without_opening_a_conversation() {
        let home = temp_home("import");
        let source = home.join("source.json");
        let mut data = ConversationData::new();
        data.apply_event(
            &crate::channels::AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: "a".into(),
                status: Status::Idle,
                inbox_id: None,
            }),
            None,
        );
        std::fs::write(&source, serde_json::to_vec(&data).unwrap()).expect("source");

        import_snapshot(&home, &source).expect("import succeeds");
        let loaded = read_data(&conversation_dir(&home)).expect("reads back");
        assert_eq!(loaded.state, Some(Status::Idle));
        assert_eq!(loaded.epoch, data.epoch);
        let _ = std::fs::remove_dir_all(&home);
    }
}
