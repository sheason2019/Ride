//! One daemon, reached with a session cookie: where it is, and the session
//! every request that needs one presents.
//!
//! This is everything the resources need and nothing they offer. A path goes
//! in, a reply comes out, and the session is attached to every request that
//! needs one. A session this client signs itself is held until shortly
//! before it expires; a 401 still means it is stale, so it is signed again
//! once and the request is sent again. A session it was handed is presented
//! as it is.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use super::sse::{SseStream, events_of};
use super::transport::Transport;
use super::{ApiError, Failure};
use crate::RidePaths;
use crate::credential::{ACCESS_TTL, TokenIssuer};

/// How long before a token this client signed expires it is given up for a
/// fresh one: a request whose body is a live stream cannot be sent again
/// after a 401.
const RENEW_BEFORE: Duration = Duration::from_secs(60);

/// How long a stream stays open before its reopening waits from the shortest
/// backoff again: one that ends sooner keeps backing off.
const STEADY: Duration = Duration::from_secs(10);

/// How many reopenings lie between a local session's attempts to start this
/// machine's daemon, once an outage's first one has gone by. A cold start is
/// not free — it may bring a whole workspace up — so it is tried when the
/// break is fresh, then only now and again while the capped backoff ticks,
/// not on every wait.
const TAKEOVER_EVERY: u32 = 8;

/// How often the socket this client holds is pinged, and how long a silence
/// on it goes on before the socket is taken for dead: a link that dies
/// without a word is found inside this window, and opened again. The
/// protocol answers a ping with a pong by itself; the server needs nothing
/// of its own.
const PING_EVERY: Duration = Duration::from_secs(10);
const QUIET_AFTER: Duration = Duration::from_secs(30);

/// Where a client's access token comes from.
#[derive(Debug)]
pub(crate) enum Credential {
    /// A token handed over: one the daemon issued for its secret.
    Token(String),
    /// The daemon's signing key, in the home this client shares with it.
    Key(RidePaths),
}

/// An item a socket's binary frames carry, read back where a text frame's
/// item would be parsed from JSON: an item the second protocol sends with
/// its bytes bare. Implemented by the stream's own event, beside the frame
/// codec that writes it.
pub(crate) trait BinaryReadable: Sized {
    /// Reads one binary frame, or says why it will not read.
    fn read_binary(bytes: &[u8]) -> Result<Self, String>;
}

/// The daemon, reached: a transport, and the token it is reached with.
///
/// It knows paths, not agents or prompts — each domain's client speaks
/// through it. Held behind an `Arc` so that the client and every domain it
/// assembles share one of these.
#[derive(Debug)]
pub(crate) struct Session {
    transport: Transport,
    credential: Credential,
    /// The token this client signed, and when to stop presenting it.
    signed: Mutex<Option<(String, Instant)>>,
    /// Where each agent socket this client holds writes to, by the slot it
    /// opened: the stream a screen watches and the one a command reads each
    /// keep their own, so neither takes the other's socket away.
    egress: Mutex<HashMap<String, tokio::sync::mpsc::Sender<String>>>,
}

impl Session {
    pub(crate) fn new(credential: Credential, base_url: impl Into<String>) -> Self {
        Self {
            transport: Transport::new(base_url),
            credential,
            signed: Mutex::new(None),
            egress: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        self.transport.base_url()
    }

    /// The session token to present: the one handed over, or one signed here
    /// that is good for a while yet.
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

    /// A fresh session token, signed with the key at `key`, held until
    /// shortly before it expires.
    fn sign(&self, key: &Path) -> Result<String, ApiError> {
        let token = TokenIssuer::load(key)?.issue_access(ACCESS_TTL)?;
        if let Ok(mut held) = self.signed.lock() {
            *held = Some((token.clone(), Instant::now() + ACCESS_TTL - RENEW_BEFORE));
        }
        Ok(token)
    }

    // ---- the requests a domain is built out of ----

    async fn send_authorized(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response, ApiError> {
        let session = self.session_token()?;
        let resp = self
            .transport
            .send(method.clone(), path, body, Some(&session))
            .await?;
        let Credential::Key(paths) = &self.credential else {
            return Ok(resp);
        };
        if resp.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(resp);
        }
        let fresh = self.sign(&paths.jwt_key())?;
        self.transport.send(method, path, body, Some(&fresh)).await
    }

    /// POST one binary body to `path` and read its JSON reply.
    pub(crate) async fn post_bytes<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Vec<u8>,
    ) -> Result<T, ApiError> {
        let resp = self.send_bytes_authorized(Method::POST, path, body).await?;
        Ok(serde_json::from_value(Self::json_of(resp).await?)?)
    }

    async fn send_bytes_authorized(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> Result<reqwest::Response, ApiError> {
        let session = self.session_token()?;
        let resp = self
            .transport
            .send_bytes(method.clone(), path, body.clone(), Some(&session))
            .await?;
        let Credential::Key(paths) = &self.credential else {
            return Ok(resp);
        };
        if resp.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(resp);
        }
        let fresh = self.sign(&paths.jwt_key())?;
        self.transport
            .send_bytes(method, path, body, Some(&fresh))
            .await
    }

    /// GET `path` and read its reply as bytes, for media.
    pub(crate) async fn bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        let resp = self.send_authorized(Method::GET, path, None).await?;
        Ok(Self::success(resp).await?.bytes().await?.to_vec())
    }

    /// GET `path` and write its body to `dest` as it comes: a video never
    /// sits whole in memory. Written beside `dest` and renamed when whole,
    /// so a half file is never read as the media it names.
    pub(crate) async fn download(
        &self,
        path: &str,
        dest: &std::path::Path,
    ) -> Result<(), ApiError> {
        use tokio::io::AsyncWriteExt;
        let mut resp = Self::success(self.send_authorized(Method::GET, path, None).await?).await?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| io_error(parent, err))?;
        }
        let temp = dest.with_extension(format!("tmp-{}", Uuid::new_v4()));
        let mut file = tokio::fs::File::create(&temp)
            .await
            .map_err(|err| io_error(&temp, err))?;
        loop {
            let chunk = match resp.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(err) => {
                    let _ = tokio::fs::remove_file(&temp).await;
                    return Err(ApiError::from(err));
                }
            };
            if let Err(err) = file.write_all(&chunk).await {
                let _ = tokio::fs::remove_file(&temp).await;
                return Err(io_error(&temp, err));
            }
        }
        file.flush().await.map_err(|err| io_error(&temp, err))?;
        drop(file);
        tokio::fs::rename(&temp, dest)
            .await
            .map_err(|err| io_error(dest, err))
    }

    /// Send `body` to `path` and read its reply as a `T`.
    pub(crate) async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<T, ApiError> {
        let body = serde_json::to_value(body)?;
        let resp = self.send_authorized(method, path, Some(&body)).await?;
        Ok(serde_json::from_value(Self::json_of(resp).await?)?)
    }

    /// Open the event stream at `path`. What the caller gets is the stream:
    /// the address is made here and dropped here. The `Send` is the stream's
    /// own watching half, which holds its items while it waits.
    pub(crate) async fn sse<T: DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
    ) -> Result<SseStream<T>, ApiError> {
        let resp = self.send_authorized(Method::GET, path, None).await?;
        Ok(events_of(Self::success(resp).await?))
    }

    /// The event stream at `path()`, opened again whenever it ends: a stream
    /// ends when its reader falls behind, and each opening states where the
    /// reader stands — a version vector, say — so reopening is the normal way
    /// back. A local session also starts this machine's embedded daemon if
    /// none holds `daemon.lock`, so a client takes over the home after its
    /// previous holder exited; a remote session never starts one. Only if
    /// reopening after that still fails does the break come out as an error.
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

    /// The same stream, over a socket: opened again whenever it ends, as
    /// `live` is.
    pub(crate) fn live_socket<T: DeserializeOwned + BinaryReadable + Send + 'static>(
        self: &Arc<Self>,
        slot: &str,
        path: impl Fn() -> String + Send + Sync + 'static,
    ) -> SseStream<T> {
        let opening = self.clone();
        let slot = slot.to_string();
        self.retrying(move || {
            let opening = opening.clone();
            let slot = slot.clone();
            let path = path();
            Box::pin(async move {
                let (events, egress) = opening.socket::<T>(&path).await?;
                opening
                    .egress
                    .lock()
                    .expect("egress lock poisoned")
                    .insert(slot, egress);
                Ok(events)
            })
        })
    }

    /// Writes one frame to the socket at `slot`. None is open when the
    /// stream is between connections: the frame is dropped, and the state
    /// it carried is sent when the stream opens again.
    pub(crate) fn write(&self, slot: &str, text: String) -> Result<(), ApiError> {
        let egress = self
            .egress
            .lock()
            .expect("egress lock poisoned")
            .get(slot)
            .cloned()
            .ok_or_else(|| ApiError::Other("the agent stream is not open".into()))?;
        egress
            .try_send(text)
            .map_err(|err| ApiError::Other(format!("socket: {err}")))
    }

    /// Takes the socket at `slot` away, closing it: a stream done with its
    /// own leaves no connection open behind it. The next stream that opens
    /// there takes its place.
    pub(crate) fn close_socket(&self, slot: &str) {
        self.egress
            .lock()
            .expect("egress lock poisoned")
            .remove(slot);
    }

    /// Open the stream at `path` and read it to its end: the same item on an
    /// SSE event and on a socket frame. The socket is kept company by a
    /// ping, and one that stays quiet past its answer is given up as dead.
    pub(crate) async fn socket<T: DeserializeOwned + BinaryReadable + Send + 'static>(
        &self,
        path: &str,
    ) -> Result<(SseStream<T>, tokio::sync::mpsc::Sender<String>), ApiError> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let token = self.session_token()?;
        let url = self.transport.socket_url(path);
        // The handshake headers are the ones a client request carries: a
        // request built from nothing would lack the key the upgrade needs.
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|err| ApiError::Other(format!("socket: {err}")))?;
        for (name, value) in Transport::signed_headers(&token) {
            let value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&value)
                .map_err(|err| ApiError::Other(format!("socket: {err}")))?;
            request.headers_mut().insert(name, value);
        }
        // Nagle is off: the frames this socket carries are small — a token at
        // a time — and coalescing them costs a 40-200ms wait per frame a
        // screen would feel as a stutter.
        let (frames, _) =
            tokio_tungstenite::connect_async_tls_with_config(request, None, true, None)
                .await
                .map_err(|err| {
                    // A refused upgrade carries the same failure a request would.
                    if let tokio_tungstenite::tungstenite::Error::Http(response) = &err {
                        let status = response.status().as_u16();
                        let failure = response
                            .body()
                            .as_deref()
                            .and_then(|body| serde_json::from_slice::<Failure>(body).ok())
                            .unwrap_or_else(|| {
                                Failure::new("http", format!("the daemon answered {status}"))
                            });
                        return ApiError::Api {
                            status,
                            failure: failure.with_status(status),
                        };
                    }
                    ApiError::Other(format!("socket: {err}"))
                })?;
        let (mut sink, input) = frames.split();
        let (egress, mut outgoing) = tokio::sync::mpsc::channel::<String>(32);
        // One task writes what the rest of the client hands it, pings on a
        // steady beat, and closes the socket when nothing holds the sender
        // any more. A link that dies without a word answers no ping, and
        // the reading end below gives the socket up once its silence has
        // gone on long enough.
        tokio::spawn(async move {
            let mut beat = tokio::time::interval(PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = beat.tick() => {
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Ping(
                                Vec::new().into(),
                            ))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    text = outgoing.recv() => {
                        let Some(text) = text else { break };
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Text(text.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let _ = sink.close().await;
        });
        // Any frame — a pong above all, which carries nothing else — says
        // the socket is still alive; the stamp it leaves holds the stream
        // open, and a silence past its window closes it as an error
        // reopening will mend.
        let heard = Arc::new(Mutex::new(Instant::now()));
        let marking = heard.clone();
        let frames = input.filter_map(move |frame| {
            let marking = marking.clone();
            async move {
                *marking.lock().expect("heard lock poisoned") = Instant::now();
                match frame {
                    Ok(tokio_tungstenite::tungstenite::Message::Text(text)) => {
                        let text = text.to_string();
                        // A frame the reader cannot parse is skipped, not
                        // fatal: a daemon a step ahead speaks an event this
                        // build does not know, and one such frame must not
                        // end the stream for good — the next frame still
                        // arrives, and a missed document move comes back on
                        // the next open, which the version it left behind
                        // asks for.
                        match serde_json::from_str::<T>(&text) {
                            Ok(item) => Some(Ok(item)),
                            Err(err) => {
                                eprintln!("warning: a socket frame did not read: {err}");
                                None
                            }
                        }
                    }
                    // A binary frame carries the second protocol's busy
                    // stream — read the same way a text frame's item is
                    // parsed, and skipped the same way when it will not
                    // read, so a daemon a step ahead cannot end the stream.
                    Ok(tokio_tungstenite::tungstenite::Message::Binary(bytes)) => {
                        match T::read_binary(&bytes) {
                            Ok(item) => Some(Ok(item)),
                            Err(err) => {
                                eprintln!("warning: a socket frame did not read: {err}");
                                None
                            }
                        }
                    }
                    // The daemon closed the socket: the stream ends now, not
                    // when the wait for a frame runs out. Skipped, a closed
                    // socket would look like a quiet one for another window,
                    // and a screen would sit on a copy nothing is sending.
                    Ok(tokio_tungstenite::tungstenite::Message::Close(_)) => {
                        Some(Err(ApiError::Other("socket: the daemon closed it".into())))
                    }
                    Ok(_) => None,
                    Err(err) => Some(Err(ApiError::Other(format!("socket: {err}")))),
                }
            }
        });
        let mut frames = frames.boxed();
        let watching = async_stream::stream! {
            loop {
                let quiet = QUIET_AFTER.saturating_sub(
                    heard.lock().expect("heard lock poisoned").elapsed(),
                );
                tokio::select! {
                    _ = tokio::time::sleep(quiet) => {
                        // The wait ran out on the last frame's clock: one
                        // that arrived without passing an item by — a pong,
                        // say — pushes the next wait out, and only a true
                        // silence ends the stream.
                        if heard.lock().expect("heard lock poisoned").elapsed() >= QUIET_AFTER {
                            yield Err(ApiError::Other("socket: the daemon went quiet".into()));
                            return;
                        }
                    }
                    frame = frames.next() => match frame {
                        Some(frame) => yield frame,
                        None => return,
                    },
                }
            }
        };
        Ok((watching.boxed(), egress))
    }

    /// `open` whenever the stream it returns ends, until one ends for a
    /// reason retrying will not mend.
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
                tokio::time::sleep(backoff(attempt)).await;
                if let Credential::Key(paths) = &session.credential {
                    // The daemon this client dials is brought up when the
                    // break began — the holder may just have left — and then
                    // only every [`TAKEOVER_EVERY`]th reopening: an outage
                    // that outlasts the first start is not met with a cold
                    // start on each capped wait.
                    if fresh || attempt % TAKEOVER_EVERY == 0 {
                        let _ = crate::Daemon::embedded_in(paths).await;
                    }
                }
            }
        }
        .boxed()
    }

    /// POST a live body to `path`. A body that keeps producing cannot be sent
    /// twice, so a 401 is not retried; a signed token is renewed ahead of
    /// expiry so that one is not met.
    pub(crate) async fn post_stream(
        &self,
        path: &str,
        body: reqwest::Body,
    ) -> Result<reqwest::Response, ApiError> {
        let session = self.session_token()?;
        self.transport.send_stream(path, body, Some(&session)).await
    }

    /// Read a reply as JSON: the body when the daemon accepted it, the status
    /// and the body when it did not. The one place a response becomes a result.
    async fn json_of(resp: reqwest::Response) -> Result<Value, ApiError> {
        Ok(Self::success(resp).await?.json::<Value>().await?)
    }

    async fn success(resp: reqwest::Response) -> Result<reqwest::Response, ApiError> {
        let status = resp.status();
        if status.is_success() {
            Ok(resp)
        } else {
            let status = status.as_u16();
            let body = resp.text().await.unwrap_or_default();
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

/// POST `body` to `path` on the daemon at `base_url` unsigned, as a client
/// with no token yet asks for one, and read its reply as a `T`.
pub(crate) async fn post_unsigned<T: DeserializeOwned>(
    base_url: &str,
    path: &str,
    body: &impl serde::Serialize,
) -> Result<T, ApiError> {
    let body = serde_json::to_value(body)?;
    let resp = Transport::new(base_url)
        .send(Method::POST, path, Some(&body), None)
        .await?;
    Ok(serde_json::from_value(Session::json_of(resp).await?)?)
}

/// The wait before the `attempt`th reopening: the first is not waited for at
/// all — a break is the link between two processes, and a screen is sitting
/// on whatever the copy holds until it is mended — and each after doubles
/// from a quarter second, up to two. Eight, as it was, was long enough for a
/// daemon that restarted to look gone.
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
        ApiError::Http(_) | ApiError::Sse(_) | ApiError::Other(_) => true,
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
        // A fresh break is not waited for: the stream is opened again at once.
        assert_eq!(ms(1), 0);
        assert_eq!(ms(2), 250);
        assert_eq!(ms(3), 500);
        assert_eq!(ms(4), 1000);
        assert_eq!(ms(5), 2000);
        assert_eq!(ms(20), 2000);
    }

    #[test]
    fn only_transient_errors_are_retried() {
        assert!(retryable(&ApiError::Other("boom".into())));
        assert!(retryable(&ApiError::Api {
            status: 503,
            failure: Failure::new("api", "busy"),
        }));
        for status in [400, 401, 404] {
            assert!(!retryable(&ApiError::Api {
                status,
                failure: Failure::new("api", "permanent"),
            }));
        }
    }
}
