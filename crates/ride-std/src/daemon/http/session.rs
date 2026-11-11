//! Pure WIT-backed HTTP and WebSocket client session (`Session`).
//!
//! All network and embedded-daemon operations travel over `ride:kernel/bus`
//! (`"http.fetch"`, `"http.stream.*"`, `"ws.open"`, `"ws.send"`, `"daemon.embedded"`),
//! with zero native-mode compatibility branches.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use super::sse::SseStream;
use super::{ApiError, Failure};
use crate::daemon::RidePaths;
use crate::daemon::connection::{CONNECT_ID_HEADER, connect_id};
use crate::ride::kernel::bus;
use crate::rt::{WireHttpRequest, WireHttpResponse, WireWsConnect};
use crate::{CallContext, Frame};

pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
const ZIP: &str = "application/zip";
const STEADY: Duration = Duration::from_secs(10);
const TAKEOVER_EVERY: u32 = 8;

#[derive(Debug, Clone)]
pub struct WsEgress {
    ws_id: String,
}

impl WsEgress {
    pub async fn send(&self, text: String) -> Result<(), crate::BusError> {
        bus::call(
            CallContext::default(),
            "ws.send".into(),
            Frame::new(&self.ws_id, text.into_bytes()),
        )
        .await
        .map(drop)
    }
}

#[derive(Debug)]
pub struct Session {
    base_url: String,
    /// Where the embedded daemon lives, for a client that keeps this home.
    local: Option<RidePaths>,
    egress: Mutex<Option<WsEgress>>,
}

impl Session {
    pub(crate) fn new(local: Option<RidePaths>, base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            local,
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
        let wire = WireHttpRequest {
            method: method.to_string(),
            path: url.to_string(),
            query: String::new(),
            headers: headers.to_vec(),
            body_b64: base64::engine::general_purpose::STANDARD.encode(body.unwrap_or_default()),
        };
        let req = Frame::json("http.fetch", &wire)?;
        let resp = bus::call(CallContext::default(), "http.fetch".into(), req).await?;
        let decoded: WireHttpResponse = resp.decode()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(decoded.body_b64.as_bytes())
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        Ok((decoded.status, bytes))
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
        let req = Frame::json("ws.open", &WireWsConnect { url, headers })?;
        let mut reader = bus::open(CallContext::default(), "ws.open".into(), req)
            .await
            .map_err(ApiError::from)?;
        let first = reader
            .next()
            .await
            .ok_or_else(|| ApiError::Other("socket closed before open".into()))??;
        if first.head != "open" {
            return Err(ApiError::Other(
                String::from_utf8_lossy(&first.body).into_owned(),
            ));
        }
        let ws_id = String::from_utf8_lossy(&first.body).into_owned();
        let egress = WsEgress { ws_id };
        let stream = async_stream::stream! {
            while let Some(item) = reader.next().await {
                let frame = match item {
                    Ok(frame) => frame,
                    Err(err) => {
                        yield Err(ApiError::from(err));
                        break;
                    }
                };
                match frame.head.as_str() {
                    "text" => {
                        let Ok(text) = String::from_utf8(frame.body) else { continue };
                        match serde_json::from_str::<T>(&text) {
                            Ok(val) => yield Ok(val),
                            Err(err) => {
                                eprintln!("warning: a socket frame did not read: {err}");
                            }
                        }
                    }
                    "err" => {
                        yield Err(ApiError::Other(String::from_utf8_lossy(&frame.body).into_owned()));
                        break;
                    }
                    _ => {}
                }
            }
        }
        .boxed();
        Ok((stream, egress))
    }

    fn retrying<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        open: impl Fn() -> BoxFuture<'static, Result<SseStream<T>, ApiError>> + Send + Sync + 'static,
    ) -> SseStream<T> {
        let session = self.clone();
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
                let fresh = attempt == 0;
                attempt = attempt.saturating_add(1);
                crate::rt::sleep(backoff(attempt)).await;
                if let Some(paths) = &session.local
                    && (fresh || attempt % TAKEOVER_EVERY == 0)
                {
                    let _ = bus::call(CallContext::default(),
                        "daemon.embedded".into(),
                        Frame::new(paths.root().to_string_lossy().into_owned(), Vec::new()),
                    )
                    .await;
                }
            }
        }
        .boxed()
    }

    pub(crate) async fn post_stream(
        &self,
        path: &str,
        mut chunks: BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let headers = Self::request_headers();
        let wire = WireHttpRequest {
            method: "POST".into(),
            path: self.url(path),
            query: String::new(),
            headers,
            body_b64: String::new(),
        };
        let open_req = Frame::json("http.stream.open", &wire)?;
        let opened = bus::call(CallContext::default(), "http.stream.open".into(), open_req).await?;
        let stream_id = opened.head;
        while let Some(Ok(chunk)) = chunks.next().await {
            if bus::call(
                CallContext::default(),
                "http.stream.chunk".into(),
                Frame::new(&stream_id, chunk.to_vec()),
            )
            .await
            .is_err()
            {
                break;
            }
        }
        let resp = bus::call(
            CallContext::default(),
            "http.stream.end".into(),
            Frame::new(&stream_id, Vec::new()),
        )
        .await?;
        let decoded: WireHttpResponse = resp.decode()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(decoded.body_b64.as_bytes())
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        Ok((decoded.status, bytes))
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
        let session = |base: &str| Session::new(None, base);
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
