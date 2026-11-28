//! One shared cancel table for the agent's in-flight runs and compactions.
//! Both the turn runner and the folder need the same thing: register an id,
//! let the loop watch for a stop, and tell every loop on teardown why it is
//! going. Keeping it in one place stops the two copies drifting.

/// Why an in-flight run or compaction was told to stop. `Cancelled` is a
/// person's stop, written into the document; `Detached` is this process going
/// away, which leaves the document as it stands for the workspace to resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelReason {
    Cancelled,
    Detached,
}

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;

static CANCELS: LazyLock<Mutex<HashMap<String, watch::Sender<CancelReason>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register an id, returning the watch its loop listens on.
pub(crate) fn begin(run_id: &str) -> watch::Receiver<CancelReason> {
    let (cancel, rx) = watch::channel(CancelReason::Cancelled);
    CANCELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(run_id.to_string(), cancel);
    rx
}

/// Stop one id with `reason`. An id that already ended is a no-op.
fn stop(run_id: &str, reason: CancelReason) {
    if let Some(cancel) = CANCELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(run_id)
    {
        let _ = cancel.send(reason);
    }
}

/// Cancel one run by id, for `ride-std::agent::cancel`. A compaction registers
/// under its agent id, so it is the teardown's `detach_all` that stops one.
pub(crate) fn cancel(run_id: &str) {
    stop(run_id, CancelReason::Cancelled);
}

/// Teardown: every loop hands back `Detached` so the workspace resumes the
/// turn itself, under the breaker.
pub(crate) fn detach_all() {
    for cancel in CANCELS.lock().unwrap_or_else(|e| e.into_inner()).values() {
        let _ = cancel.send(CancelReason::Detached);
    }
}

/// Whether a watch now says to stop, and with which reason.
pub(crate) fn stopping(rx: &watch::Receiver<CancelReason>) -> Option<CancelReason> {
    if rx.has_changed().unwrap_or(false) {
        Some(*rx.borrow())
    } else {
        None
    }
}

/// Forget an id once its loop ended.
pub(crate) fn forget(run_id: &str) {
    CANCELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(run_id);
}
