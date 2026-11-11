//! Portable async execution, timers, wire envelopes, and host service dispatch:
//! - On `wasm32`, routes directly over WIT `ride:kernel/bus` imports.
//! - On native (`not(target_arch = "wasm32")`), calls `ride_kernel::host` directly.

use crate::Frame;
use futures::FutureExt;
use futures::future::{AbortHandle, Abortable, BoxFuture, Either};
use futures::stream::{BoxStream, FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpSseRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireWsOpen {
    pub conn_id: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireBashRequest {
    pub command: String,
    pub timeout_ms: u64,
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireStdioRequest {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct ResourceSnapshot {
    pub pid: u32,
    pub process_cpu_pct: f32,
    pub process_mem_bytes: u64,
    pub host_cpu_pct: f32,
    pub host_mem_used_bytes: u64,
}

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
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(fut);
        } else {
            let _ = std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(fut);
                }
            });
        }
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
            Frame::new("sys.sleep", dur.as_millis().to_string().into_bytes()),
        )
        .await;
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

pub fn sse_stream(req: HttpSseRequest) -> BoxStream<'static, Result<Frame, String>> {
    #[cfg(target_arch = "wasm32")]
    {
        Box::pin(async_stream::try_stream! {
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let in_frame = Frame::new(req.url, body);
            match crate::ride::kernel::bus::open("http.sse.stream".into(), in_frame.clone()).await {
                Ok(mut reader) => {
                    while let Some(frame) = reader.next().await {
                        yield frame;
                    }
                }
                Err(_) => {
                    let resp = crate::ride::kernel::bus::call("http.sse".into(), in_frame).await?;
                    let frames: Vec<String> =
                        serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
                    for data in frames {
                        yield Frame::new("sse", data.into_bytes());
                    }
                }
            }
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use ride_kernel::BusModule as _;
        Box::pin(async_stream::try_stream! {
            let http_mod = ride_kernel::host::HttpHostModule::new();
            let orch = ride_kernel::Orchestrator::new();
            let kreq = ride_kernel::host::HttpSseRequest {
                url: req.url,
                headers: req.headers,
                body: req.body,
            };
            let frame = ride_kernel::Frame::json("http.sse.stream", &kreq)?;
            let mut stream = http_mod.open(&orch.bus(), "http.sse.stream", frame).await?;
            while let Some(item) = stream.next().await {
                let f = item?;
                yield Frame::new(f.head, f.body);
            }
        })
    }
}

pub fn bash_stream(req: WireBashRequest) -> BoxStream<'static, Result<Frame, String>> {
    #[cfg(target_arch = "wasm32")]
    {
        Box::pin(async_stream::try_stream! {
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let mut reader = crate::ride::kernel::bus::open(
                "sys.bash".into(),
                Frame::new("sys.bash", body),
            )
            .await?;
            while let Some(frame) = reader.next().await {
                yield frame;
            }
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        ride_kernel::host::run_bash_stream(ride_kernel::host::WireBashRequest {
            command: req.command,
            timeout_ms: req.timeout_ms,
            cwd: req.cwd,
        })
        .map(|res| res.map(|f| Frame::new(f.head, f.body)))
        .boxed()
    }
}

pub async fn stdio_stream(
    req: WireStdioRequest,
) -> Result<BoxStream<'static, Result<Frame, String>>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        let mut reader =
            crate::ride::kernel::bus::open("sys.stdio".into(), Frame::new(req.name, body)).await?;
        let stream = async_stream::stream! {
            while let Some(frame) = reader.next().await {
                yield Ok(frame);
            }
        };
        Ok(Box::pin(stream))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use ride_kernel::BusModule as _;
        let sys_mod = ride_kernel::host::SysHostModule::new();
        let orch = ride_kernel::Orchestrator::new();
        let kreq = ride_kernel::host::WireStdioRequest {
            name: req.name,
            command: req.command,
            args: req.args,
            env: req.env,
            cwd: req.cwd,
        };
        let frame = ride_kernel::Frame::json("sys.stdio", &kreq)?;
        let stream = sys_mod.open(&orch.bus(), "sys.stdio", frame).await?;
        Ok(stream
            .map(|res| res.map(|f| Frame::new(f.head, f.body)))
            .boxed())
    }
}

pub async fn sys_info() -> ResourceSnapshot {
    #[cfg(target_arch = "wasm32")]
    {
        let Ok(resp) = crate::ride::kernel::bus::call("sys.info".into(), Frame::empty()).await
        else {
            return ResourceSnapshot::default();
        };
        serde_json::from_slice(&resp.body).unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static SAMPLER: LazyLock<std::sync::Mutex<ride_kernel::host::ResourceSampler>> =
            LazyLock::new(|| std::sync::Mutex::new(ride_kernel::host::ResourceSampler::new()));
        let s = SAMPLER.lock().unwrap_or_else(|e| e.into_inner()).refresh();
        ResourceSnapshot {
            pid: s.pid,
            process_cpu_pct: s.process_cpu_pct,
            process_mem_bytes: s.process_mem_bytes,
            host_cpu_pct: s.host_cpu_pct,
            host_mem_used_bytes: s.host_mem_used_bytes,
        }
    }
}

pub fn host_machine_code() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        String::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        ride_kernel::host::host_machine_code()
    }
}
