//! In-process pending model selection shared between `/chat`, `/agents`, and `/models`
//! inside the `ride-std-chat` Peer WASM component (single-threaded).

use std::cell::RefCell;
use std::task::Waker;

#[derive(Default)]
struct State {
    value: Option<String>,
    version: u64,
    waker: Option<Waker>,
}

thread_local! {
    static PENDING: RefCell<State> = RefCell::new(State::default());
}

pub fn get() -> Option<String> {
    PENDING.with(|cell| cell.borrow().value.clone())
}

pub fn set(next: Option<String>) {
    let clean = next.filter(|s| !s.is_empty());
    let waker = PENDING.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.value == clean {
            return None;
        }
        st.value = clean;
        st.version = st.version.wrapping_add(1);
        st.waker.take()
    });
    if let Some(w) = waker {
        w.wake();
    }
}

pub fn version() -> u64 {
    PENDING.with(|cell| cell.borrow().version)
}

pub fn poll_changed(seen_version: u64, waker: &Waker) -> bool {
    PENDING.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.version != seen_version {
            true
        } else {
            st.waker = Some(waker.clone());
            false
        }
    })
}
