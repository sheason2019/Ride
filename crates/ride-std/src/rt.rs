//! Pure WIT-backed async runtime, timers, wire envelopes, and host capability
//! calls inside `ride_std.wasm` (zero native-mode compatibility shims).

pub use crate::ResourceSnapshot;
use crate::ride::kernel::bus;
use crate::{CallContext, Frame};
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
pub struct WireWsConnect {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireSysEnv {
    pub cwd: String,
    pub os: String,
    pub arch: String,
    pub machine_code: String,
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
    let _ = bus::call(
        CallContext::default(),
        "sys.sleep".into(),
        Frame::new(dur.as_millis().to_string(), Vec::new()),
    )
    .await;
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
    Box::pin(async_stream::try_stream! {
        let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        let in_frame = Frame::new(req.url, body);
        match bus::open(CallContext::default(), "http.sse.stream".into(), in_frame.clone()).await {
            Ok(mut reader) => {
                while let Some(item) = reader.next().await {
                    match item {
                        Ok(frame) => yield frame,
                        Err(err) => Err(err.to_string())?,
                    }
                }
            }
            Err(_) => {
                let resp = bus::call(CallContext::default(), "http.sse".into(), in_frame)
                    .await
                    .map_err(|err| err.to_string())?;
                let frames: Vec<String> =
                    serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
                for data in frames {
                    yield Frame::new("sse", data.into_bytes());
                }
            }
        }
    })
}

pub fn bash_stream(req: WireBashRequest) -> BoxStream<'static, Result<Frame, String>> {
    Box::pin(async_stream::try_stream! {
        let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        let mut reader = bus::open(
            CallContext::default(),
            "sys.bash".into(),
            Frame::new("sys.bash", body),
        )
        .await
        .map_err(|err| err.to_string())?;
        while let Some(item) = reader.next().await {
            match item {
                Ok(frame) => yield frame,
                Err(err) => Err(err.to_string())?,
            }
        }
    })
}

pub async fn stdio_stream(
    req: WireStdioRequest,
) -> Result<BoxStream<'static, Result<Frame, String>>, String> {
    let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
    let mut reader = bus::open(
        CallContext::default(),
        "sys.stdio".into(),
        Frame::new(req.name, body),
    )
    .await
    .map_err(|err| err.to_string())?;
    let stream = async_stream::stream! {
        while let Some(item) = reader.next().await {
            match item {
                Ok(frame) => yield Ok(frame),
                Err(err) => yield Err(err.to_string()),
            }
        }
    };
    Ok(Box::pin(stream))
}

pub async fn sys_info() -> ResourceSnapshot {
    let Ok(resp) = bus::call(CallContext::default(), "sys.info".into(), Frame::empty()).await
    else {
        return ResourceSnapshot::default();
    };
    serde_json::from_slice(&resp.body).unwrap_or_default()
}

pub async fn refresh_host_env() {
    if let Ok(resp) = bus::call(CallContext::default(), "sys.env".into(), Frame::empty()).await
        && let Ok(env) = serde_json::from_slice::<WireSysEnv>(&resp.body)
    {
        crate::daemon::connection::set_host_env(env.machine_code, env.cwd, env.os, env.arch);
    }
}
