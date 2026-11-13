//! Pure WIT-backed HTTP and WebSocket client session (`Session`).
//!
//! Network requests use native `wasi:http@0.3.0`; WebSocket dialing and
//! embedded-daemon takeover travel over `ride:kernel/bus`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use super::sse::SseStream;
use super::{ApiError, Failure};
use crate::machine::dispatch::{CONNECT_ID_HEADER, connect_id};
use crate::platform::http as wasi_http;
use crate::ride::kernel::ws;
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

fn typed_error(err: crate::ride::kernel::types::BusError) -> crate::BusError {
    crate::BusError {
        code: err.code,
        message: err.message,
        status: err.status,
        detail: err.detail,
    }
}

pub use crate::platform::wire::MAX_SOCKET_FRAME_BYTES;
const ZIP: &str = "application/zip";
const STEADY: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct WsEgress {
    conn_id: String,
}

impl WsEgress {
    pub async fn send(&self, text: String) -> Result<(), crate::BusError> {
        ws::send(self.conn_id.clone(), text)
            .await
            .map_err(typed_error)
    }
}

pub(crate) enum WsInbound {
    Text(String),
    Closed(Option<String>),
}

static WS_CHANNELS: LazyLock<Mutex<HashMap<String, UnboundedSender<WsInbound>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn deliver_ws(conn_id: &str, text: String) -> bool {
    let sender = WS_CHANNELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(conn_id)
        .cloned();
    sender.is_some_and(|tx| tx.send(WsInbound::Text(text)).is_ok())
}

pub(crate) fn close_ws(conn_id: &str, reason: Option<String>) -> bool {
    let sender = WS_CHANNELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(conn_id);
    sender.is_some_and(|tx| tx.send(WsInbound::Closed(reason)).is_ok())
}

struct WsWatchGuard {
    conn_id: String,
}

impl Drop for WsWatchGuard {
    fn drop(&mut self) {
        let conn_id = self.conn_id.clone();
        WS_CHANNELS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&conn_id);
        crate::platform::rt::spawn(async move {
            ws::unwatch(conn_id).await;
        });
    }
}

#[derive(Debug)]
pub struct Session {
    base_url: String,
    egress: Mutex<Option<WsEgress>>,
}

impl Session {
    pub(crate) fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            egress: Mutex::new(None),
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn socket_url(&self, path: &str) -> String {
        let url = self.url(path);
        if let Some(rest) = url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            url
        }
    }

    fn request_headers() -> Vec<(String, String)> {
        vec![(CONNECT_ID_HEADER.into(), connect_id().to_string())]
    }

    async fn raw_request(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let (status, _headers, bytes) = wasi_http::request(method, url, headers, body)
            .await
            .map_err(ApiError::Transport)?;
        Ok((status, bytes))
    }

    async fn send_authorized(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        self.request_json(method, path, body).await
    }

    async fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let mut headers = Self::request_headers();
        let payload = match body {
            Some(body) => {
                headers.push(("content-type".into(), "application/json".into()));
                Some(serde_json::to_vec(body)?)
            }
            None => None,
        };
        Self::raw_request(method, &self.url(path), &headers, payload).await
    }

    pub(crate) async fn post_bytes<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Vec<u8>,
    ) -> Result<T, ApiError> {
        let mut headers = Self::request_headers();
        headers.push(("content-type".into(), ZIP.into()));
        let (status, bytes) =
            Self::raw_request("POST", &self.url(path), &headers, Some(body)).await?;
        Ok(serde_json::from_value(Self::json_of(status, bytes)?)?)
    }

    pub async fn bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        let (status, bytes) = self.send_authorized("GET", path, None).await?;
        Self::success(status, bytes)
    }

    pub(crate) async fn download(
        &self,
        path: &str,
        dest: &std::path::Path,
    ) -> Result<(), ApiError> {
        let bytes = self.bytes(path).await?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
        }
        let temp = dest.with_extension(format!("tmp-{}", Uuid::new_v4()));
        std::fs::write(&temp, &bytes).map_err(|err| io_error(&temp, err))?;
        std::fs::rename(&temp, dest).map_err(|err| io_error(dest, err))
    }

    pub(crate) async fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<T, ApiError> {
        let body = if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("DELETE") {
            None
        } else {
            Some(serde_json::to_value(body)?)
        };
        let (status, bytes) = self.send_authorized(method, path, body.as_ref()).await?;
        Ok(serde_json::from_value(Self::json_of(status, bytes)?)?)
    }

    pub(crate) async fn sse<T: DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
    ) -> Result<SseStream<T>, ApiError> {
        Ok(self.socket::<T>(path).await?.0)
    }

    pub(crate) fn live<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        path: impl Fn() -> String + Send + Sync + 'static,
    ) -> SseStream<T> {
        let opening = self.clone();
        self.retrying(move || {
            let opening = opening.clone();
            let path = path();
            Box::pin(async move { opening.sse::<T>(&path).await })
        })
    }

    pub(crate) fn live_duplex<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        path: impl Fn() -> String + Send + Sync + 'static,
    ) -> SseStream<T> {
        let opening = self.clone();
        self.retrying(move || {
            let opening = opening.clone();
            let path = path();
            Box::pin(async move {
                let (events, egress) = opening.socket::<T>(&path).await?;
                if let Ok(mut held) = opening.egress.lock() {
                    *held = Some(egress);
                }
                Ok(events)
            })
        })
    }

    pub(crate) async fn write(&self, frame: String) -> bool {
        let egress = self.egress.lock().ok().and_then(|held| held.clone());
        match egress {
            Some(egress) => egress.send(frame).await.is_ok(),
            None => false,
        }
    }

    pub(crate) async fn socket<T: DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
    ) -> Result<(SseStream<T>, WsEgress), ApiError> {
        let url = self.socket_url(path);
        let headers = Self::request_headers();
        let conn_id = Uuid::new_v4().to_string();
        let (tx, mut rx) = unbounded_channel();
        WS_CHANNELS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(conn_id.clone(), tx);
        if let Err(err) = ws::watch(conn_id.clone(), url, headers).await {
            WS_CHANNELS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&conn_id);
            return Err(ApiError::from(typed_error(err)));
        }
        let egress = WsEgress {
            conn_id: conn_id.clone(),
        };
        let guard = WsWatchGuard {
            conn_id: conn_id.clone(),
        };
        let stream = async_stream::stream! {
            let _guard = guard;
            while let Some(item) = rx.recv().await {
                match item {
                    WsInbound::Text(text) => match serde_json::from_str::<T>(&text) {
                        Ok(val) => yield Ok(val),
                        Err(err) => {
                            eprintln!("warning: a socket frame did not read: {err}");
                        }
                    },
                    WsInbound::Closed(reason) => {
                        if let Some(reason) = reason {
                            yield Err(ApiError::Other(reason));
                        }
                        break;
                    }
                }
            }
            WS_CHANNELS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&conn_id);
        }
        .boxed();
        Ok((stream, egress))
    }

    fn retrying<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        open: impl Fn() -> BoxFuture<'static, Result<SseStream<T>, ApiError>> + Send + Sync + 'static,
    ) -> SseStream<T> {
        async_stream::stream! {
            let mut attempt = 0u32;
            loop {
                match open().await {
                    Ok(mut events) => {
                        let opened = Instant::now();
                        let mut heard_any = false;
                        while let Some(event) = events.next().await {
                            match event {
                                Ok(item) => {
                                    heard_any = true;
                                    yield Ok(item);
                                }
                                Err(err) if !retryable(&err) => {
                                    yield Err(err);
                                    return;
                                }
                                Err(_) => break,
                            }
                        }
                        if heard_any || opened.elapsed() >= STEADY {
                            attempt = 0;
                        }
                    }
                    Err(err) => {
                        if !retryable(&err) {
                            yield Err(err);
                            return;
                        }
                        if attempt > 0 {
                            yield Err(err);
                        }
                    }
                }
                attempt = attempt.saturating_add(1);
                crate::platform::rt::sleep(backoff(attempt)).await;
            }
        }
        .boxed()
    }

    pub(crate) async fn post_stream(
        &self,
        path: &str,
        chunks: BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let headers = Self::request_headers();
        let (status, bytes) = wasi_http::post_stream(&self.url(path), &headers, chunks)
            .await
            .map_err(ApiError::Transport)?;
        Ok((status, bytes))
    }

    fn json_of(status: u16, bytes: Vec<u8>) -> Result<Value, ApiError> {
        let bytes = Self::success(status, bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn success(status: u16, bytes: Vec<u8>) -> Result<Vec<u8>, ApiError> {
        if (200..300).contains(&status) {
            Ok(bytes)
        } else {
            let body = String::from_utf8_lossy(&bytes);
            Err(ApiError::Api {
                status,
                failure: Failure::from_http(status, &body),
            })
        }
    }
}

fn io_error(path: &std::path::Path, err: std::io::Error) -> ApiError {
    ApiError::Other(format!("{}: {err}", path.display()))
}

fn backoff(attempt: u32) -> Duration {
    const BASE_MS: u64 = 250;
    const MAX_MS: u64 = 2_000;
    if attempt <= 1 {
        return Duration::ZERO;
    }
    let shift = attempt.saturating_sub(2).min(3);
    Duration::from_millis((BASE_MS << shift).min(MAX_MS))
}

fn retryable(err: &ApiError) -> bool {
    match err {
        ApiError::Transport(_) | ApiError::Other(_) => true,
        ApiError::Api { status, .. } => matches!(status, 408 | 425 | 429 | 500..=599),
        ApiError::Json(_) | ApiError::Io(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_grows_then_caps() {
        let ms = |attempt| backoff(attempt).as_millis();
        assert_eq!(ms(1), 0);
        assert_eq!(ms(2), 250);
        assert_eq!(ms(3), 500);
        assert_eq!(ms(4), 1000);
        assert_eq!(ms(5), 2000);
        assert_eq!(ms(20), 2000);
    }

    #[test]
    fn a_path_lands_on_the_base_without_a_second_slash() {
        let session = |base: &str| Session::new(base);
        assert_eq!(
            session("http://127.0.0.1:17433").socket_url("/api/agents/a1/socket"),
            "ws://127.0.0.1:17433/api/agents/a1/socket"
        );
        assert_eq!(
            session("https://sheason.site:30005/").socket_url("/api/agents/a1/socket"),
            "wss://sheason.site:30005/api/agents/a1/socket"
        );
    }
}
