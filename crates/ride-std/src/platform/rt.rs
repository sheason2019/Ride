//! Pure WIT-backed async runtime, timers, wire envelopes, and host capability
//! calls inside `ride_std.wasm` (zero native-mode compatibility shims).

pub use crate::ResourceSnapshot;
pub use crate::platform::config::{load_config, save_config};
use crate::ride::kernel::{process, sys};
use futures::FutureExt;
use futures::future::{AbortHandle, Abortable, BoxFuture, Either};
use futures::stream::{BoxStream, FuturesUnordered, StreamExt};
use std::future::Future;
use std::sync::LazyLock;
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

static TASK_QUEUE: LazyLock<(
    mpsc::UnboundedSender<BoxFuture<'static, ()>>,
    std::sync::Mutex<Option<mpsc::UnboundedReceiver<BoxFuture<'static, ()>>>>,
)> = LazyLock::new(|| {
    let (tx, rx) = mpsc::unbounded_channel();
    (tx, std::sync::Mutex::new(Some(rx)))
});

/// Drains background tasks spawned via [`spawn`] inside the Wasm component's
/// persistent concurrent store (`"__ride_pump"`).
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

pub async fn sleep(dur: Duration) {
    if dur.is_zero() {
        return;
    }
    sys::sleep(dur.as_millis() as u64).await;
}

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

pub fn bash_stream(
    req: process::BashRequest,
) -> BoxStream<'static, Result<process::BashEvent, String>> {
    Box::pin(async_stream::try_stream! {
        let mut reader = process::bash(req).await.map_err(|err| err.message)?;
        while let Some(event) = reader.next().await {
            yield event;
        }
    })
}

pub async fn stdio_stream(
    req: process::StdioRequest,
) -> Result<BoxStream<'static, Result<String, String>>, String> {
    let mut reader = process::stdio(req).await.map_err(|err| err.message)?;
    let stream = async_stream::stream! {
        while let Some(item) = reader.next().await {
            match item {
                Ok(line) => yield Ok(line),
                Err(err) => yield Err(err.message),
            }
        }
    };
    Ok(Box::pin(stream))
}

pub async fn sys_info() -> ResourceSnapshot {
    let snapshot = sys::info().await;
    ResourceSnapshot {
        pid: snapshot.pid,
        process_cpu_pct: snapshot.process_cpu_pct,
        process_mem_bytes: snapshot.process_mem_bytes,
        host_cpu_pct: snapshot.host_cpu_pct,
        host_mem_used_bytes: snapshot.host_mem_used_bytes,
    }
}

pub async fn refresh_host_env() {
    let env = sys::env().await;
    crate::machine::dispatch::set_host_env(env.machine_code, env.cwd, env.os, env.arch);
}
