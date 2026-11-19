//! Pure WIT-backed HTTP and WebSocket client session (`Session`).
//!
//! Network requests use native `wasi:http@0.3.0`; frames travel as
//! `ride-network` chains, and this session's `handle` is what a frame arriving
//! on a channel it watches is handed to.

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

pub use crate::platform::wire::MAX_SOCKET_FRAME_BYTES;
const ZIP: &str = "application/zip";
const STEADY: Duration = Duration::from_secs(10);
/// How long one daemon call may take to come back. An ask that outruns it has
/// lost its answer — a response after this is someone else's — and the caller
/// hears that instead of waiting on a daemon that stopped speaking.
const RPC_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct WsEgress {
    channel: String,
}

impl WsEgress {
    pub async fn send(&self, text: String) -> Result<(), crate::BusError> {
        if crate::network::emit(&self.channel, None, text).await {
            Ok(())
        } else {
            Err(crate::BusError::new(
                "unavailable",
                "no live connection took the frame",
            ))
        }
    }
}

pub struct Session {
    base_url: String,
    egress: Mutex<Option<WsEgress>>,
    rpc: Arc<RpcPending>,
}

#[derive(Default)]
struct RpcPending {
    waiters: Mutex<
        std::collections::HashMap<
            String,
            tokio::sync::oneshot::Sender<crate::platform::wire::RpcResponse>,
        >,
    >,
    /// The refusal the host's transport last gave a write — a daemon's 401
    /// for a token it did not sign. Kept so every request fails with it while
    /// it stands; a response that arrives clears it.
    refused: Mutex<Option<Failure>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Session {
    pub(crate) fn new(base_url: impl Into<String>) -> Self {
        let rpc = Arc::new(RpcPending::default());
        let pending = rpc.clone();
        crate::platform::rt::spawn(async move {
            use crate::platform::wire::{RPC_CHANNEL, RpcResponse};
            let mut answers = crate::network::read(RPC_CHANNEL);
            // The link coming back is what un-refuses this session: a refusal
            // that a working link mends — anything but the gate's own
            // 401/403 — retires the moment the dialer says one opened, and
            // the asks this session had given up on go out on the new link.
            let mut relinks = crate::network::read(crate::network::LINK_UP);
            loop {
                let text = tokio::select! {
                    text = answers.recv() => {
                        let Some(text) = text else { break };
                        text
                    }
                    frame = relinks.recv() => {
                        let Some(_) = frame else { break };
                        let permanent = pending
                            .refused
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                            .and_then(|failure| failure.status)
                            .is_some_and(|status| status == 401 || status == 403);
                        if !permanent {
                            *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        }
                        continue;
                    }
                };
                if let Ok(crate::view::SyncFrame::Error { failure }) =
                    serde_json::from_str::<crate::view::SyncFrame>(&text)
                {
                    // A goodbye is the transport's, not the daemon's: what was
                    // asked of that link fails, but the door is not shut — the
                    // next ask goes out on the next link as if nothing had
                    // been refused.
                    let dropped = failure.code == crate::platform::wire::LINK_GONE_FAILURE;
                    if !dropped {
                        *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(failure.clone());
                    }
                    let mut waiters = pending.waiters.lock().unwrap_or_else(|e| e.into_inner());
                    for (_, tx) in waiters.drain() {
                        let body = serde_json::json!({ "error": failure })
                            .to_string()
                            .into_bytes();
                        let _ = tx.send(crate::platform::wire::RpcResponse {
                            id: String::new(),
                            status: failure.status.unwrap_or(503),
                            headers: Vec::new(),
                            body: crate::platform::wire::encode_bytes(&body),
                        });
                    }
                    continue;
                }
                if let Ok(resp) = serde_json::from_str::<RpcResponse>(&text) {
                    *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    if let Some(tx) = pending
                        .waiters
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.id)
                    {
                        let _ = tx.send(resp);
                    }
                }
            }
        });
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            egress: Mutex::new(None),
            rpc,
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    fn request_headers() -> Vec<(String, String)> {
        vec![(CONNECT_ID_HEADER.into(), connect_id().to_string())]
    }

    async fn raw_request(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        use crate::platform::wire::{RPC_CHANNEL, RpcRequest, decode_bytes, encode_bytes};
        let id = Uuid::new_v4().to_string();
        let request = RpcRequest {
            id,
            method: method.to_string(),
            path: path.to_string(),
            headers: headers.to_vec(),
            body: body.map(|bytes| encode_bytes(&bytes)).unwrap_or_default(),
        };
        let frame = serde_json::to_string(&request)?;
        // A refusal the transport already heard answers at once: the door is
        // shut, and asking again would only hear it shut again.
        if let Some(failure) = self
            .rpc
            .refused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(ApiError::from(failure));
        }
        let mut attempt = 0u32;
        let answered = loop {
            // The waiter goes in just before the ask: a goodbye for a link the
            // request never travelled on has to find nothing to cancel here,
            // or the next link's answer would land on a request already
            // declared dead.
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.rpc
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(request.id.clone(), tx);
            if crate::network::emit(RPC_CHANNEL, None, frame.clone()).await {
                break crate::platform::rt::timeout(RPC_TIMEOUT, rx).await;
            }
            // The ask went nowhere. Take the waiter back before hearing
            // whether the door is shut for good, then let the link that is
            // here now carry the next ask.
            self.rpc
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request.id);
            // The transport carries a dialer's refusal to this session as an
            // error frame: once it lands, stop asking — the door is shut.
            if let Some(failure) = self
                .rpc
                .refused
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                return Err(ApiError::from(failure));
            }
            attempt += 1;
            if attempt >= 100 {
                return Err(ApiError::Other("no daemon took the request".into()));
            }
            crate::platform::rt::sleep(Duration::from_millis(50)).await;
        };
        // The wait is over either way: a waiter left behind would answer a
        // response that comes after this caller gave up on it, and hold the
        // map entry for a request nobody is reading.
        self.rpc
            .waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request.id);
        let resp = match answered {
            Ok(Ok(resp)) => resp,
            Ok(Err(_)) => return Err(ApiError::Other("rpc response cancelled".into())),
            Err(()) => return Err(ApiError::Other("rpc timed out".into())),
        };
        let bytes = decode_bytes(&resp.body).map_err(|err| ApiError::Other(err.to_string()))?;
        Ok((resp.status, bytes))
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
        self.raw_request(method, path, &headers, payload).await
    }

    pub(crate) async fn post_bytes<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Vec<u8>,
    ) -> Result<T, ApiError> {
        let mut headers = Self::request_headers();
        headers.push(("content-type".into(), ZIP.into()));
        let (status, bytes) = self.raw_request("POST", path, &headers, Some(body)).await?;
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
        channel: &str,
        subscribe: String,
    ) -> Result<SseStream<T>, ApiError> {
        Ok(self.socket::<T>(channel, subscribe).await?.0)
    }

    pub(crate) fn live<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        channel: &'static str,
        subscribe: impl Fn() -> String + Send + Sync + 'static,
    ) -> SseStream<T> {
        let opening = self.clone();
        self.retrying(move || {
            let opening = opening.clone();
            let subscribe = subscribe();
            Box::pin(async move { opening.sse::<T>(channel, subscribe).await })
        })
    }

    pub(crate) fn live_duplex<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        channel: &'static str,
        subscribe: impl Fn() -> String + Send + Sync + 'static,
    ) -> SseStream<T> {
        let opening = self.clone();
        self.retrying(move || {
            let opening = opening.clone();
            let subscribe = subscribe();
            Box::pin(async move {
                let (events, egress) = opening.socket::<T>(channel, subscribe).await?;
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
        channel: &str,
        subscribe: String,
    ) -> Result<(SseStream<T>, WsEgress), ApiError> {
        // Open the reader before asking, so a frame the daemon answers at once
        // still finds it; a reader nothing was sent to is dropped with the
        // stream it belongs to.
        let mut inbound = crate::network::read(channel);
        if !crate::network::emit(channel, None, subscribe).await {
            return Err(ApiError::Other("no daemon took the subscription".into()));
        }
        let egress = WsEgress {
            channel: channel.to_string(),
        };
        let stream = async_stream::stream! {
            while let Some(text) = inbound.recv().await {
                match serde_json::from_str::<T>(&text) {
                    Ok(val) => yield Ok(val),
                    Err(err) => {
                        // A goodbye the stream's own type cannot read is still
                        // a goodbye: a replaced daemon module ends every
                        // stream it served, and a listing's reader learns it
                        // here — the frame's shape is the listing's, but the
                        // refusal is the wire's. End so the retrying reopens
                        // on the successor; the aborted instance cannot end
                        // this reader itself.
                        if serde_json::from_str::<serde_json::Value>(&text)
                            .ok()
                            .and_then(|frame| {
                                frame.get("failure")?.get("code")?.as_str().map(str::to_string)
                            })
                            .is_some_and(|code| code == "stream_gone")
                        {
                            break;
                        }
                        eprintln!("warning: a socket frame did not read: {err}");
                    }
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
                // The wait hears the link: the dialer announces a fresh one,
                // and the subscription this stream exists for goes out again
                // at once. The failure was the link's, and the link is back —
                // waiting out a backoff against a door that just opened is
                // what turned a one-second break into a long one.
                let link = crate::network::link_up();
                tokio::select! {
                    _ = crate::platform::rt::sleep(backoff(attempt)) => {}
                    _ = link.notified() => attempt = 0,
                }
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
        let mut body = Vec::new();
        let mut chunks = std::pin::pin!(chunks);
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|err| ApiError::Other(err.to_string()))?;
            body.extend_from_slice(&chunk);
        }
        self.raw_request("POST", path, &headers, Some(body)).await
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
