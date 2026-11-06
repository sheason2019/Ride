//! One daemon, reached with a session cookie: where it is, and the session
//! every request that needs one presents.
//!
//! This is everything the resources need and nothing they offer. A path goes
//! in, a reply comes out, and the session is attached to every request that
//! needs one. A session this client signs itself is held until shortly
//! before it expires; a 401 still means it is stale, so it is signed again
//! once and the request is sent again. A session it was handed is presented
//! as it is.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::future::BoxFuture;
use reqwest::{Client, Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use super::sse::{SseStream, events_of};
use super::{ApiError, Failure};
use crate::RidePaths;
use crate::connection::{CONNECT_ID_HEADER, connect_id};
use crate::credential::{ACCESS_TTL, SESSION_COOKIE, TokenIssuer};

/// How long before a token this client signed expires it is given up for a
/// fresh one: a request whose body is a live stream cannot be sent again
/// after a 401.
const RENEW_BEFORE: Duration = Duration::from_secs(60);

/// What a body of bare bytes is called on the wire. Everything a client sends
/// as bytes is either a bundled export or a conversation's ops; both are
/// opaque here, and neither side inspects the bytes past this header.
const ZIP: &str = "application/zip";

/// How long a stream stays open before its reopening waits from the shortest
/// backoff again: one that ends sooner keeps backing off.
const STEADY: Duration = Duration::from_secs(10);

/// How many reopenings lie between a local session's attempts to start this
/// machine's daemon, once an outage's first one has gone by. A cold start is
/// not free — it may bring a whole workspace up — so it is tried when the
/// break is fresh, then only now and again while the capped backoff ticks,
/// not on every wait.
const TAKEOVER_EVERY: u32 = 8;

/// Where a client's access token comes from.
#[derive(Debug)]
pub enum Credential {
    /// A token handed over: one the daemon issued for its secret.
    Token(String),
    /// The daemon's signing key, in the home this client shares with it.
    Key(RidePaths),
}

/// The daemon, reached: a transport, and the token it is reached with.
///
/// It knows paths, not agents or prompts — each domain's client speaks
/// through it. Held behind an `Arc` so that the client and every domain it
/// assembles share one of these.
#[derive(Debug)]
pub struct Session {
    /// Where the daemon is, without a trailing slash, and the client every
    /// request goes through. The only place a URL exists: a path goes in, an
    /// address comes out, and the address never leaves this file.
    base_url: String,
    http: Client,
    credential: Credential,
    /// The token this client signed, and when to stop presenting it.
    signed: Mutex<Option<(String, Instant)>>,
}

impl Session {
    pub(crate) fn new(credential: Credential, base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http: Client::new(),
            credential,
            signed: Mutex::new(None),
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// An absolute path on the daemon: `url("/api/agents")`.
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// What signs a request: the session cookie, and this process's
    /// connection.
    fn signed_headers(session: &str) -> [(&'static str, String); 2] {
        [
            ("Cookie", format!("{SESSION_COOKIE}={session}")),
            (CONNECT_ID_HEADER, connect_id().to_string()),
        ]
    }

    /// `req` with the cookie and this process's `connect_id`, when there is a
    /// session to sign with.
    fn signed(req: RequestBuilder, session: &str) -> RequestBuilder {
        Self::signed_headers(session)
            .into_iter()
            .fold(req, |req, (name, value)| req.header(name, value))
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
        let resp = self.post_json(method.clone(), path, body, &session).await?;
        match self.fresher(&resp)? {
            Some(fresh) => self.post_json(method, path, body, &fresh).await,
            None => Ok(resp),
        }
    }

    /// Put a JSON body on the wire at `path`, the way every request but a
    /// binary one goes. `session` is the token the caller already decided on —
    /// nothing here chooses whether a request is signed.
    async fn post_json(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        session: &str,
    ) -> Result<reqwest::Response, ApiError> {
        let mut req = self.http.request(method, self.url(path));
        if let Some(body) = body {
            let encoded = serde_json::to_vec(body)?;
            req = req.header("content-type", "application/json").body(encoded);
        }
        Ok(Self::signed(req, session).send().await?)
    }

    /// Send bytes to `path`, as the media type they are. The bytes are kept by
    /// the caller, so a fresh token can send them again.
    async fn send_bytes(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        session: &str,
    ) -> Result<reqwest::Response, ApiError> {
        let req = self
            .http
            .request(method, self.url(path))
            .header("content-type", ZIP)
            .body(body);
        Ok(Self::signed(req, session).send().await?)
    }

    /// A token to send `resp`'s request again with, when the daemon refused
    /// the one it carried and this client is the one that signs tokens. None
    /// says the answer stands: it was accepted, or the token was handed over
    /// and there is nothing here that could refresh it.
    fn fresher(&self, resp: &reqwest::Response) -> Result<Option<String>, ApiError> {
        let Credential::Key(paths) = &self.credential else {
            return Ok(None);
        };
        if resp.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(None);
        }
        Ok(Some(self.sign(&paths.jwt_key())?))
    }

    /// POST one binary body to `path` and read its JSON reply.
    pub(crate) async fn post_bytes<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Vec<u8>,
    ) -> Result<T, ApiError> {
        let resp = self.try_bytes(Method::POST, path, body.clone()).await?;
        Ok(serde_json::from_value(Self::json_of(resp).await?)?)
    }

    /// PUT one binary body to `path` and read its JSON reply: what a client
    /// pushes of the conversation it wrote, bare, with no envelope to peel.
    /// PUT a document's bytes to `path`: nothing comes back, since the write
    /// is one side's and the document every side reads is the answer.
    pub(crate) async fn put_whole(&self, path: &str, body: Vec<u8>) -> Result<(), ApiError> {
        self.try_bytes(Method::PUT, path, body).await?;
        Ok(())
    }

    /// PUT the live store's bytes to `path`: nothing comes back but the
    /// daemon's word that it took them.
    pub(crate) async fn put_live(&self, path: &str, body: Vec<u8>) -> Result<(), ApiError> {
        self.try_bytes(Method::PUT, path, body).await?;
        Ok(())
    }

    /// `method` with `body` to `path`, signed again once if this client signs
    /// its own tokens and the one it presented was refused. The bytes are
    /// kept so the second attempt sends them: a body that is already written
    /// may be replayed, unlike the live body [`Self::post_stream`] sends.
    async fn try_bytes(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> Result<reqwest::Response, ApiError> {
        let session = self.session_token()?;
        let resp = self
            .send_bytes(method.clone(), path, body.clone(), &session)
            .await?;
        match self.fresher(&resp)? {
            Some(fresh) => self.send_bytes(method, path, body, &fresh).await,
            None => Ok(resp),
        }
    }

    /// GET `path` and read its reply as bytes: a conversation's document, an
    /// exported bundle, a media file.
    pub async fn bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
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
    /// ends when its reader falls behind, so reopening is the normal way back,
    /// and what it opens with is a fresh snapshot of where things stand. A
    /// local session also starts this machine's embedded daemon if none holds
    /// `daemon.lock`, so a client takes over the home after its previous
    /// holder exited; a remote session never starts one. Only if reopening
    /// after that still fails does the break come out as an error.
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
        // A live body cannot be replayed, so a refusal is not retried: the
        // token is renewed ahead of expiry instead, so that one is not met.
        let req = self.http.post(self.url(path)).body(body);
        Ok(Self::signed(req, &session).send().await?)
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
    let req = Client::new()
        .post(format!("{}{path}", base_url.trim_end_matches('/')))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&body)?);
    let resp = req.send().await?;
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
    fn a_path_lands_on_the_base_without_a_second_slash() {
        let session = |base: &str| Session::new(Credential::Token("t".into()), base);
        assert_eq!(
            session("http://127.0.0.1:17433").url("/api/agents/a1/doc"),
            "http://127.0.0.1:17433/api/agents/a1/doc"
        );
        assert_eq!(
            session("https://sheason.site:30005/").url("/api/agents/a1/doc"),
            "https://sheason.site:30005/api/agents/a1/doc"
        );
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
