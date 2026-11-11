//! Portable async execution, timers, and host service dispatch across
//! Wasm components (via WIT `ride:kernel/bus`) and native host processes.

use crate::host_io::{
    HttpSseRequest, ResourceSnapshot, WireBashRequest, WireFrame, WireStdioRequest,
};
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
    #[cfg(target_arch = "wasm32")]
    {
        let _ = TASK_QUEUE.0.send(Box::pin(fut));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = TASK_QUEUE.0.send(Box::pin(async {}));
        // Native callers (DaemonClient, tests) run on Tokio; dispatch via a
        // lightweight poller or HostIo's sleep executor.
        spawn_native(Box::pin(fut));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_native(fut: BoxFuture<'static, ()>) {
    if let Some(host) = crate::host_io::try_host_io() {
        host.spawn(fut);
    } else {
        let _ = std::thread::spawn(move || futures::executor::block_on(fut));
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
    if dur.is_zero() {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = crate::ride::kernel::bus::call(
            "sys.sleep".into(),
            crate::Frame {
                head: dur.as_millis().to_string(),
                body: Vec::new(),
            },
        )
        .await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(host) = crate::host_io::try_host_io() {
            host.sleep(dur).await;
        } else {
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            std::thread::spawn(move || {
                std::thread::sleep(dur);
                let _ = tx.send(());
            });
            let _ = rx.await;
        }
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

pub fn sse_stream(req: HttpSseRequest) -> BoxStream<'static, Result<WireFrame, String>> {
    #[cfg(target_arch = "wasm32")]
    {
        Box::pin(async_stream::try_stream! {
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let in_frame = crate::Frame {
                head: req.url,
                body,
            };
            match crate::ride::kernel::bus::open("http.sse.stream".into(), in_frame.clone()).await {
                Ok(mut reader) => {
                    while let Some(frame) = reader.next().await {
                        yield WireFrame::new(frame.head, frame.body);
                    }
                }
                Err(_) => {
                    let resp = crate::ride::kernel::bus::call("http.sse".into(), in_frame).await?;
                    let frames: Vec<String> =
                        serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
                    for data in frames {
                        yield WireFrame::new("sse", data.into_bytes());
                    }
                }
            }
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::host_io::host_io().sse_stream(req)
    }
}

pub fn bash_stream(req: WireBashRequest) -> BoxStream<'static, Result<WireFrame, String>> {
    #[cfg(target_arch = "wasm32")]
    {
        Box::pin(async_stream::try_stream! {
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let mut reader = crate::ride::kernel::bus::open(
                "sys.bash".into(),
                crate::Frame {
                    head: "sys.bash".into(),
                    body,
                },
            )
            .await?;
            while let Some(frame) = reader.next().await {
                yield WireFrame::new(frame.head, frame.body);
            }
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::host_io::host_io().bash_stream(req)
    }
}

pub async fn stdio_stream(
    req: WireStdioRequest,
) -> Result<BoxStream<'static, Result<WireFrame, String>>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        let mut reader = crate::ride::kernel::bus::open(
            "sys.stdio".into(),
            crate::Frame {
                head: req.name,
                body,
            },
        )
        .await?;
        let stream = async_stream::stream! {
            while let Some(frame) = reader.next().await {
                yield Ok(WireFrame::new(frame.head, frame.body));
            }
        };
        Ok(Box::pin(stream))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::host_io::host_io().stdio_stream(req).await
    }
}

pub async fn sys_info() -> ResourceSnapshot {
    #[cfg(target_arch = "wasm32")]
    {
        let Ok(resp) = crate::ride::kernel::bus::call(
            "sys.info".into(),
            crate::Frame {
                head: String::new(),
                body: Vec::new(),
            },
        )
        .await
        else {
            return ResourceSnapshot::default();
        };
        serde_json::from_slice(&resp.body).unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(host) = crate::host_io::try_host_io() {
            host.sys_info()
        } else {
            ResourceSnapshot::default()
        }
    }
}

pub async fn fetch_machine_code() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let Ok(resp) = crate::ride::kernel::bus::call(
            "sys.machine_code".into(),
            crate::Frame {
                head: String::new(),
                body: Vec::new(),
            },
        )
        .await
        else {
            return String::new();
        };
        String::from_utf8(resp.body).unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(host) = crate::host_io::try_host_io() {
            host.machine_code()
        } else {
            String::new()
        }
    }
}
