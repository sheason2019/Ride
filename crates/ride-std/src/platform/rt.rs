//! Pure WIT-backed async runtime, timers, wire envelopes, and host capability
//! calls inside `ride_std.wasm` (zero native-mode compatibility shims).

pub use crate::platform::config::{load_config, save_config};
use crate::ride::kernel::{process, sys};
use futures::FutureExt;
use futures::future::{AbortHandle, Abortable, BoxFuture, Either};
use futures::stream::{BoxStream, FuturesUnordered, StreamExt};
use std::future::Future;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Starts the guest-local pump once, on the first async export that needs it.
pub fn ensure_pump_started() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::SeqCst) {
        let _ = wit_bindgen::rt::async_support::spawn_local(pump_forever());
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
    #[cfg(target_arch = "wasm32")]
    {
        let _ = TASK_QUEUE.0.send(Box::pin(fut));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        tokio::spawn(fut);
    }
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
    #[cfg(target_arch = "wasm32")]
    {
        let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
        if nanos == 0 {
            return;
        }
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        tokio::time::sleep(dur).await;
    }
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

pub async fn spawn_process(
    req: process::SpawnRequest,
    stdin: Option<wit_bindgen::rt::async_support::StreamReader<String>>,
) -> Result<BoxStream<'static, process::ProcessEvent>, String> {
    #[cfg(target_arch = "wasm32")]
    {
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
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = stdin;
        let mut cmd = tokio::process::Command::new(&req.command);
        cmd.args(&req.args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in &req.env {
            cmd.env(key, value);
        }
        if let Some(cwd) = &req.cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().map_err(|err| err.to_string())?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<process::ProcessEvent>();
        if let Some(stdout) = stdout {
            let tx = tx.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, BufReader};
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if tx.send(process::ProcessEvent::Stdout(line)).is_err() {
                        break;
                    }
                }
            });
        }
        if let Some(stderr) = stderr {
            let tx = tx.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, BufReader};
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if tx.send(process::ProcessEvent::Stderr(line)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let stream = async_stream::stream! {
            while let Some(event) = rx.recv().await {
                yield event;
            }
            let status = child.wait().await;
            let code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
            yield process::ProcessEvent::Exit(code);
        };
        Ok(Box::pin(stream))
    }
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
