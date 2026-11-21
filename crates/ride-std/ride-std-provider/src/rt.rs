//! Guest tasks: [`spawn`] puts a task on this component's own task set,
//! where it outlives every caller's scope — the component, not the caller,
//! owns what it runs. One `spawn_local` per task, no drainer of its own.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use wit_bindgen::rt::async_support::spawn_local;

/// Starts the shared pump once, on the first async export that needs it.
///
/// The tasks queued through `ride_std_core::rt` — anything this module hands
/// to that queue rather than to `spawn_local` — only run once a drainer is
/// polling it, and `wit-bindgen` polls a task within the component-model task
/// that spawned it: so the pump has to be started by an export that outlives
/// every turn, which is `init` and this module's `handle`.
pub fn ensure_pump_started() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::SeqCst) {
        drop(spawn_local(ride_std_core::rt::pump_forever()));
    }
}

/// Queue a background task for the component's task set to run.
pub fn spawn<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    drop(spawn_local(fut));
}
