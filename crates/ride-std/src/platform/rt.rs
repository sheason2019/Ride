//! Pure WIT-backed async runtime, timers, wire envelopes, and host capability
//! calls inside `ride_std.wasm` (zero native-mode compatibility shims).

pub use crate::platform::config::{load_config, save_config};
use crate::ride::kernel::{process, sys};
use futures::FutureExt;
use futures::future::{AbortHandle, Abortable, BoxFuture, Either};
use futures::stream::{BoxStream, FuturesUnordered, StreamExt};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::mpsc;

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

/// The queue the pump is built around: the sender anyone can push to, and the
/// receiver the pump takes out of the mutex exactly once.
type TaskQueue = (
    mpsc::UnboundedSender<Task>,
    std::sync::Mutex<Option<mpsc::UnboundedReceiver<Task>>>,
);

static TASK_QUEUE: LazyLock<TaskQueue> = LazyLock::new(|| {
    let (tx, rx) = mpsc::unbounded_channel();
    (tx, std::sync::Mutex::new(Some(rx)))
});

/// Starts the guest-local pump once, on the first async export that needs it.
pub fn ensure_pump_started() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::SeqCst) {
        // The pump outlives every caller: its handle is dropped so the task
        // detaches rather than being cancelled with the first export's scope.
        drop(wit_bindgen::rt::async_support::spawn_local(pump_forever()));
    }
}

/// Drains background tasks spawned via [`spawn`] inside the guest's task set.
pub async fn pump_forever() {
    let rx = TASK_QUEUE
        .1
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(mut rx) = rx else {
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

pub fn spawn<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let _ = TASK_QUEUE.0.send(Box::pin(fut));
}

pub fn spawn_abortable<F>(fut: F) -> AbortGuard
where
    F: Future<Output = ()> + Send + 'static,
{
    let (handle, reg) = AbortHandle::new_pair();
    let wrapped = Abortable::new(fut, reg);
    spawn(async move {
        let _ = wrapped.await;
    });
    AbortGuard { handle }
}

/// The error a spawned task resolves to when it is cancelled before finishing.
#[derive(Debug)]
pub struct TaskCancelled;

/// A spawned task's handle: awaiting it yields the task's output (or a
/// cancellation error), and `is_finished` reports completion without waiting.
pub struct TaskHandle<T> {
    done: Arc<AtomicBool>,
    handle: wit_bindgen::JoinHandle<T>,
}

impl<T> TaskHandle<T> {
    pub fn is_finished(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

impl<T> Future for TaskHandle<T> {
    type Output = Result<T, TaskCancelled>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        match std::pin::Pin::new(&mut self.handle).poll(cx) {
            std::task::Poll::Ready(Some(out)) => std::task::Poll::Ready(Ok(out)),
            std::task::Poll::Ready(None) => std::task::Poll::Ready(Err(TaskCancelled)),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

/// Spawn a task on the guest task set and hand back its handle.
pub fn spawn_task<F>(fut: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let wrapped = async move {
        let out = fut.await;
        flag.store(true, Ordering::SeqCst);
        out
    };
    let handle = wit_bindgen::spawn_local(wrapped);
    TaskHandle { done, handle }
}

pub async fn sleep(dur: Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

/// `Err(())` is the whole of what a timeout has to say: the only way to fail
/// is that `dur` passed, and every caller turns it into its own message.
#[allow(
    clippy::result_unit_err,
    reason = "the unit says it all: a wait either finished or ran out"
)]
pub async fn timeout<F, T>(dur: Duration, fut: F) -> Result<T, ()>
where
    F: Future<Output = T>,
{
    let fut = std::pin::pin!(fut);
    let timer = std::pin::pin!(sleep(dur));
    match futures::future::select(fut, timer).await {
        Either::Left((val, _)) => Ok(val),
        Either::Right(((), _)) => Err(()),
    }
}

pub async fn spawn_process(
    req: process::SpawnRequest,
    stdin: Option<wit_bindgen::rt::async_support::StreamReader<String>>,
) -> Result<BoxStream<'static, process::ProcessEvent>, String> {
    let mut reader = process::spawn(req, stdin)
        .await
        .map_err(|err| err.message)?;
    let stream = async_stream::stream! {
        while let Some(event) = reader.next().await {
            yield event;
        }
    };
    Ok(Box::pin(stream))
}

pub async fn refresh_host_env() {
    let env = sys::env().await;
    crate::machine::dispatch::set_host_env(
        env.machine_code,
        env.cwd,
        env.os,
        env.arch,
        env.connect_id,
    );
}
