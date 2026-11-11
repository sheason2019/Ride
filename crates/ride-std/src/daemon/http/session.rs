//! Pure WIT-backed HTTP and WebSocket client session (`Session`).
//!
//! All network and embedded-daemon operations travel over `ride:kernel/bus`
//! (`"http.fetch"`, `"http.stream.*"`, `"ws.open"`, `"ws.send"`, `"daemon.embedded"`),
//! with zero native-mode compatibility branches.

use std::path::Path;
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
use crate::Frame;
use crate::daemon::RidePaths;
use crate::daemon::connection::{CONNECT_ID_HEADER, connect_id};
use crate::daemon::credential::{ACCESS_TTL, SESSION_COOKIE, TokenIssuer};
use crate::ride::kernel::bus;
use crate::rt::{WireHttpRequest, WireHttpResponse, WireWsConnect};

pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
const RENEW_BEFORE: Duration = Duration::from_secs(60);
const ZIP: &str = "application/zip";
const STEADY: Duration = Duration::from_secs(10);
const TAKEOVER_EVERY: u32 = 8;

#[derive(Debug)]
pub enum Credential {
    Token(String),
    Key(RidePaths),
}

#[derive(Debug, Clone)]
pub struct WsEgress {
    ws_id: String,
}

impl WsEgress {
    pub async fn send(&self, text: String) -> Result<(), String> {
        bus::call("ws.send".into(), Frame::new(&self.ws_id, text.into_bytes()))
            .await
            .map(drop)
    }
}

#[derive(Debug)]
pub struct Session {
    base_url: String,
    credential: Credential,
    signed: Mutex<Option<(String, Instant)>>,
    egress: Mutex<Option<WsEgress>>,
}

impl Session {
    pub(crate) fn new(credential: Credential, base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            credential,
            signed: Mutex::new(None),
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

    fn signed_headers(session: &str) -> Vec<(String, String)> {
        vec![
            ("Cookie".into(), format!("{SESSION_COOKIE}={session}")),
            (CONNECT_ID_HEADER.into(), connect_id().to_string()),
        ]
    }

    fn session_token(&self) -> Result<String, ApiError> {
        let paths = match &self.credential {
            Credential::Token(token) => return Ok(token.clone()),
            Credential::Key(paths) => paths,
        };
        let held = self
            .signed
            .lock()
            .ok()
            .and_then(|held| held.clone())
            .filter(|(_, renew_at)| Instant::now() < *renew_at)
            .map(|(token, _)| token);
        match held {
            Some(token) => Ok(token),
            None => self.sign(&paths.jwt_key()),
        }
    }

    fn sign(&self, key: &Path) -> Result<String, ApiError> {
        let token = TokenIssuer::load(key)?.issue_access(ACCESS_TTL)?;
        if let Ok(mut held) = self.signed.lock() {
            *held = Some((token.clone(), Instant::now() + ACCESS_TTL - RENEW_BEFORE));
        }
        Ok(token)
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
        let req = Frame::json("http.fetch", &wire).map_err(ApiError::Transport)?;
        let resp = bus::call("http.fetch".into(), req)
            .await
            .map_err(ApiError::Transport)?;
        let decoded: WireHttpResponse = resp.decode().map_err(ApiError::Transport)?;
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
        let session = self.session_token()?;
        let (status, bytes) = self.request_json(method, path, body, &session).await?;
        match self.fresher(status)? {
            Some(fresh) => self.request_json(method, path, body, &fresh).await,
            None => Ok((status, bytes)),
        }
    }

    async fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        session: &str,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let mut headers = Self::signed_headers(session);
        let payload = match body {
            Some(body) => {
                headers.push(("content-type".into(), "application/json".into()));
                Some(serde_json::to_vec(body)?)
            }
            None => None,
        };
        Self::raw_request(method, &self.url(path), &headers, payload).await
    }

    async fn send_bytes_once(
        &self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        session: &str,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        let mut headers = Self::signed_headers(session);
        headers.push(("content-type".into(), ZIP.into()));
        Self::raw_request(method, &self.url(path), &headers, Some(body)).await
    }

    fn fresher(&self, status: u16) -> Result<Option<String>, ApiError> {
        let Credential::Key(paths) = &self.credential else {
            return Ok(None);
        };
        if status != 401 {
            return Ok(None);
        }
        Ok(Some(self.sign(&paths.jwt_key())?))
    }

    pub(crate) async fn post_bytes<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Vec<u8>,
    ) -> Result<T, ApiError> {
        let session = self.session_token()?;
        let (status, bytes) = self
            .send_bytes_once("POST", path, body.clone(), &session)
            .await?;
        let (status, bytes) = match self.fresher(status)? {
            Some(fresh) => self.send_bytes_once("POST", path, body, &fresh).await?,
            None => (status, bytes),
        };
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
        let token = self.session_token()?;
        let url = self.socket_url(path);
        let headers = Self::signed_headers(&token);
        let req =
            Frame::json("ws.open", &WireWsConnect { url, headers }).map_err(ApiError::Other)?;
        let mut reader = bus::open("ws.open".into(), req).await.map_err(|msg| {
            if let Some((code_str, body)) = msg.split_once(':')
                && let Ok(status) = code_str.parse::<u16>()
            {
                return ApiError::Api {
                    status,
                    failure: Failure::from_http(status, body),
                };
            }
            ApiError::Other(msg)
        })?;
        let first = reader
            .next()
            .await
            .ok_or_else(|| ApiError::Other("socket closed before open".into()))?;
        if first.head != "open" {
            return Err(ApiError::Other(
                String::from_utf8_lossy(&first.body).into_owned(),
            ));
        }
        let ws_id = String::from_utf8_lossy(&first.body).into_owned();
        let egress = WsEgress { ws_id };
        let stream = async_stream::stream! {
            while let Some(frame) = reader.next().await {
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
                if let Credential::Key(paths) = &session.credential
                    && (fresh || attempt % TAKEOVER_EVERY == 0)
                {
                    let _ = bus::call(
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
        let session = self.session_token()?;
        let headers = Self::signed_headers(&session);
        let wire = WireHttpRequest {
            method: "POST".into(),
            path: self.url(path),
            query: String::new(),
            headers,
            body_b64: String::new(),
        };
        let open_req = Frame::json("http.stream.open", &wire).map_err(ApiError::Transport)?;
        let opened = bus::call("http.stream.open".into(), open_req)
            .await
            .map_err(ApiError::Transport)?;
        let stream_id = opened.head;
        while let Some(Ok(chunk)) = chunks.next().await {
            if bus::call(
                "http.stream.chunk".into(),
                Frame::new(&stream_id, chunk.to_vec()),
            )
            .await
            .is_err()
            {
                break;
            }
        }
        let resp = bus::call("http.stream.end".into(), Frame::new(&stream_id, Vec::new()))
            .await
            .map_err(ApiError::Transport)?;
        let decoded: WireHttpResponse = resp.decode().map_err(ApiError::Transport)?;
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

pub(crate) async fn post_unsigned<T: DeserializeOwned>(
    base_url: &str,
    path: &str,
    body: &impl serde::Serialize,
) -> Result<T, ApiError> {
    let body = serde_json::to_vec(body)?;
    let url = format!("{}{path}", base_url.trim_end_matches('/'));
    let headers = vec![("content-type".into(), "application/json".into())];
    let (status, bytes) = Session::raw_request("POST", &url, &headers, Some(body)).await?;
    Ok(serde_json::from_value(Session::json_of(status, bytes)?)?)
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
        ApiError::Json(_) | ApiError::Io(_) | ApiError::Credential(_) => false,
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
        let session = |base: &str| Session::new(Credential::Token("t".into()), base);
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
