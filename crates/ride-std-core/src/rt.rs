//! The shared task queue behind every module's guest pump: a queue anyone
//! may push to, and one drain loop — [`pump_forever`] — that runs every
//! task queued via [`spawn`], cancellable through [`spawn_abortable`]'s
//! [`AbortGuard`].
//!
//! The queue and the loop are this crate's alone, so no module keeps a
//! copy of the shape. What a module supplies is the spawn that starts the
//! loop inside its own task set — a wasm guest wraps [`pump_forever`] in
//! `wit_bindgen`'s `spawn_local`, a native caller wraps it in its runtime's
//! `spawn` — and starts it once, on the first export that needs it.
//!
//! No clock of its own lives here, on purpose: [`sleep`] and [`timeout`] take
//! the wait as a closure, so a wasm module passes its `wasi:clocks` binding
//! and a native caller its runtime's timer. What is here is the shape the
//! callers share — the nanosecond arithmetic, the zero-wait short circuit, and
//! the race — which two modules spelling separately would eventually spell
//! differently.

use futures::FutureExt;
use futures::future::{AbortHandle, Abortable, BoxFuture};
use futures::stream::{FuturesUnordered, StreamExt};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::Poll;
use std::time::Duration;
use tokio::sync::mpsc;

/// Cancels the task [`spawn_abortable`] queued, from anywhere; only the
/// first cancel has an effect.
#[derive(Clone, Debug)]
pub struct AbortGuard {
    handle: AbortHandle,
}

impl AbortGuard {
    pub fn abort(&self) {
        self.handle.abort();
    }
}

/// One spawned-but-not-yet-polled task: what the pump drains.
type Task = BoxFuture<'static, ()>;

/// The queue the pump is built around: the sender anyone can push to, and
/// the receiver the pump takes out of the mutex exactly once.
type TaskQueue = (
    mpsc::UnboundedSender<Task>,
    Mutex<Option<mpsc::UnboundedReceiver<Task>>>,
);

static TASK_QUEUE: LazyLock<TaskQueue> = LazyLock::new(|| {
    let (tx, rx) = mpsc::unbounded_channel();
    (tx, Mutex::new(Some(rx)))
});

/// Takes the queue's receiver out, once: the caller that gets `Some` is the
/// pump this instance runs, and starting it is what turns [`spawn`] from
/// queueing into running.
pub fn take_queue_receiver() -> Option<mpsc::UnboundedReceiver<Task>> {
    TASK_QUEUE
        .1
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

/// Drains background tasks queued via [`spawn`] until the queue closes,
/// which it never does: the sender lives in a `LazyLock` for the whole
/// instance. Started once per instance, inside the task set the starter
/// chose.
pub async fn pump_forever() {
    let Some(mut rx) = take_queue_receiver() else {
        futures::future::pending::<()>().await;
        return;
    };
    let mut running = FuturesUnordered::<BoxFuture<'static, ()>>::new();
    loop {
        if running.is_empty() {
            match rx.recv().await {
                Some(task) => running.push(task),
                None => break,
            }
        } else {
            futures::select_biased! {
                next = rx.recv().fuse() => {
                    if let Some(task) = next {
                        running.push(task);
                    }
                }
                _ = running.next() => {}
            }
        }
    }
}

/// Queue a background task for the pump to run.
pub fn spawn<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let _ = TASK_QUEUE.0.send(Box::pin(fut));
}

/// Queue a background task that a caller may cancel: the guard aborts it at
/// its next await point (or removes it before it starts).
pub fn spawn_abortable<F>(fut: F) -> AbortGuard
where
    F: Future<Output = ()> + Send + 'static,
{
    let (handle, registration) = AbortHandle::new_pair();
    let abortable = Abortable::new(fut, registration);
    spawn(async move {
        let _ = abortable.await;
    });
    AbortGuard { handle }
}

/// Start the drain loop once, through the caller's own spawn.
///
/// `spawn` is handed [`pump_forever`] and starts it in the task set it
/// belongs to — a wasm module `wit_bindgen`'s `spawn_local`, a native caller
/// its runtime's `spawn` — and the returned handle is dropped so the pump
/// outlives the caller rather than ending with its scope. Only the first call
/// starts anything; every later one is a no-op, which is what lets each
/// export that needs the pump ask for it without knowing who ran first.
pub fn start_pump_once<S, H>(spawn: S)
where
    S: FnOnce(Pin<Box<dyn Future<Output = ()>>>) -> H,
{
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::SeqCst) {
        drop(spawn(Box::pin(pump_forever())));
    }
}

/// `dur` in the nanoseconds a wait takes, saturating rather than wrapping.
fn nanos_of(dur: Duration) -> u64 {
    u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX)
}

/// Wait for `dur`, on the clock `wait` sleeps with.
///
/// A zero wait returns at once and never reaches the clock: `wait_for(0)` is
/// still a suspension point in some runtimes, and a caller that asked for
/// nothing should not yield for it.
pub async fn sleep<F, Fut>(dur: Duration, wait: F)
where
    F: FnOnce(u64) -> Fut,
    Fut: Future<Output = ()>,
{
    let nanos = nanos_of(dur);
    if nanos == 0 {
        return;
    }
    wait(nanos).await;
}

/// `fut`, or `Err(())` when `dur` passes first.
///
/// `Err(())` is the whole of what a timeout has to say: the only way to fail
/// is that the patience ran out, and every caller turns that into its own
/// message. `wait` is the clock, as in [`sleep`].
#[allow(
    clippy::result_unit_err,
    reason = "the unit is the answer: the wait ran out"
)]
pub async fn timeout<F, T, S, Sf>(dur: Duration, fut: F, wait: S) -> Result<T, ()>
where
    F: Future<Output = T>,
    S: FnOnce(u64) -> Sf,
    Sf: Future<Output = ()>,
{
    let fut = std::pin::pin!(fut);
    let timer = std::pin::pin!(sleep(dur, wait));
    match futures::future::select(fut, timer).await {
        futures::future::Either::Left((value, _)) => Ok(value),
        futures::future::Either::Right(((), _)) => Err(()),
    }
}

/// The error a spawned task resolves to when it is cancelled before finishing.
#[derive(Debug)]
pub struct TaskCancelled;

/// A spawned task's handle: awaiting it yields the task's output (or a
/// cancellation error), and [`Self::is_finished`] reports completion without
/// waiting.
///
/// The task belongs to the caller's spawn, which is why the join future is
/// boxed and handed in: `wit_bindgen`'s handle cannot be named here, but what
/// it resolves to can.
pub struct TaskHandle<T> {
    done: Arc<AtomicBool>,
    joined: Pin<Box<dyn Future<Output = Option<T>>>>,
}

impl<T> TaskHandle<T> {
    /// Whether the task has finished, without waiting for it.
    pub fn is_finished(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

impl<T> Future for TaskHandle<T> {
    type Output = Result<T, TaskCancelled>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        match self.joined.as_mut().poll(cx) {
            Poll::Ready(Some(out)) => Poll::Ready(Ok(out)),
            Poll::Ready(None) => Poll::Ready(Err(TaskCancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Spawn a task through `spawn` and hand back a handle that reports whether it
/// finished.
///
/// `spawn` is the caller's own — `wit_bindgen`'s `spawn_local`, whose handle
/// resolves to the output, or to `None` when the component's task set dropped
/// the task unfinished. The future is boxed on the way in: a spawned task is
/// one the spawner holds, and [`TaskHandle`] may not name the spawner's
/// handle type.
pub fn track<F, S, J>(fut: F, spawn: S) -> TaskHandle<F::Output>
where
    F: Future + 'static,
    S: FnOnce(Pin<Box<dyn Future<Output = F::Output>>>) -> J,
    J: Future<Output = Option<F::Output>> + 'static,
{
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let wrapped = async move {
        let out = fut.await;
        flag.store(true, Ordering::SeqCst);
        out
    };
    let joined = spawn(Box::pin(wrapped));
    TaskHandle {
        done,
        joined: Box::pin(joined),
    }
}

/// The runtime a wasm module of the split exposes: the pump started once, the
/// component's own clock wrapped as [`sleep`], and [`timeout`] over it.
///
/// The clock is the only part that is the module's — `wasi:clocks` is bound per
/// crate — so it is the only part `$clock` names. Everything else here is the
/// shared shape, written once: a module that spelled its own would be a second
/// answer to when a wait returns. `$for` is the awaitable form of the
/// generated `wait-for`, whose output is nothing.
#[macro_export]
macro_rules! impl_guest_rt {
    ($clock:path) => {
        /// Starts the guest-local pump once, on the first async export that
        /// needs it.
        pub fn ensure_pump_started() {
            $crate::rt::start_pump_once(wit_bindgen::rt::async_support::spawn_local);
        }

        /// The clock this component waits on, as the shared [`$crate::rt::sleep`]
        /// takes it.
        async fn wait(nanos: u64) {
            $clock(nanos).await;
        }

        pub async fn sleep(dur: std::time::Duration) {
            $crate::rt::sleep(dur, wait).await;
        }

        /// `fut`, or `Err(())` when `dur` passes first.
        #[allow(
            clippy::result_unit_err,
            reason = "the unit is the answer: the wait ran out"
        )]
        pub async fn timeout<F, T>(dur: std::time::Duration, fut: F) -> Result<T, ()>
        where
            F: std::future::Future<Output = T>,
        {
            $crate::rt::timeout(dur, fut, wait).await
        }
    };
}

/// [`impl_guest_rt`], plus the task spawn: a module that runs its own tasks
/// outside the shared queue gets [`TaskHandle`] back from this.
#[macro_export]
macro_rules! impl_guest_rt_with_tasks {
    ($clock:path) => {
        $crate::impl_guest_rt!($clock);

        /// Spawn a task on the guest task set and hand back its handle.
        pub fn spawn_task<F>(fut: F) -> $crate::rt::TaskHandle<F::Output>
        where
            F: std::future::Future + Send + 'static,
            F::Output: Send + 'static,
        {
            $crate::rt::track(fut, wit_bindgen::rt::async_support::spawn_local)
        }
    };
}
