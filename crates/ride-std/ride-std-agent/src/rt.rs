//! The guest-local task pump, timers. The queue and drain loop are the
//! shared ones in [`ride_std_core`]; what this module adds is the spawn that
//! starts the loop inside this component's own task set, and the WIT-backed
//! time calls. The pump must start from the module's own `init` — a task
//! `wit-bindgen` spawns is polled within the component-model task that
//! spawned it, so the spawner has to outlive every turn.

pub use ride_std_core::rt::{pump_forever, spawn};

use std::sync::atomic::{AtomicBool, Ordering};

/// Starts the pump once, on the first async export that needs it. The pump
/// outlives every caller: its handle is dropped so the task detaches rather
/// than being cancelled with the first export's scope.
pub fn ensure_pump_started() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::SeqCst) {
        drop(wit_bindgen::rt::async_support::spawn_local(pump_forever()));
    }
}
