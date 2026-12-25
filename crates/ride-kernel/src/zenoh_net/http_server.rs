//! Unified Kernel HTTP gateway (Axum) shared by Central and Peer runtimes:
//! - Central (`GatewayMode::Central`):
//!   - Requires `Authorization: Bearer <token>` on every endpoint (`/zenoh`,
//!     `/blobs/{sha256}`, `<storage_key>.*`, and `X-Ride-Module: <storage_key>`).
//!   - Strips `Authorization` and `X-Ride-Module` before invoking module
//!     `wasi:http/handler@0.3.0` so cluster credentials never reach WASM guests.
//! - Peer (`GatewayMode::Peer`):
//!   - Serves isolated loopback origins `http://<storage_key>-<ticket>.localhost:<port>`
//!     signed with a per-launch in-memory secret (80-bit truncated SHA-256 MAC,
//!     16 lowercase RFC 4648 base32 chars).
//!   - Rejects missing/invalid tickets with `401` and cross-site state-changing
//!     browser requests (`Sec-Fetch-Site: cross-site`) with `403`.
//!   - Dispatches to the local Peer WASM `wasi:http/handler@0.3.0` when active,
//!     or transparently reverse-proxies (streaming body + SSE) to Central with
//!     `Authorization: Bearer <token>` + `X-Ride-Module: <storage_key>`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequest, Request as AxumRequest, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode, header};
use axum::response::IntoResponse;
use futures::{SinkExt, StreamExt};
use rand::Rng;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as TungMessage;

use crate::auth::{AuthGate, PeerCredential, ct_eq};
use crate::foundation::{ensure_rustls_provider, is_valid_sha256_hex};
use crate::locator::{extract_module_subdomain, is_valid_dns_label, module_origin_url};
use crate::wasm::BusModule;

pub(crate) type BlobReader = Arc<dyn Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync>;
pub(crate) type HttpHandlerResolver = Arc<dyn Fn(&str) -> Option<Arc<dyn BusModule>> + Send + Sync>;

const RIDE_MODULE_HEADER: &str = "x-ride-module";
const PEER_TICKET_CONTEXT: &[u8] = b"ride-peer-http-v1|";
const PEER_TICKET_BYTES: usize = 10;
const PEER_TICKET_LEN: usize = 16;
const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub(crate) struct CentralApex {
    pub(crate) auth: AuthGate,
    pub(crate) internal_zenoh_ws_url: String,
    pub(crate) read_blob: BlobReader,
}

/// Per-launch in-memory MAC authority issuing and verifying per-module Peer
/// HTTP capability subdomains (`<storage_key>-<16_base32>.localhost:<port>`).
#[derive(Clone)]
pub(crate) struct PeerHttpGate {
    secret: Arc<[u8; 32]>,
}

impl std::fmt::Debug for PeerHttpGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PeerHttpGate(<redacted>)")
    }
}

impl PeerHttpGate {
    pub(crate) fn new() -> Self {
        let mut secret = [0u8; 32];
        rand::rng().fill_bytes(&mut secret);
        Self {
            secret: Arc::new(secret),
        }
    }

    pub(crate) fn ticket_for(&self, storage_key: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(PEER_TICKET_CONTEXT);
        hasher.update(self.secret.as_ref());
        hasher.update(b"|");
        hasher.update(storage_key.as_bytes());
        let digest = hasher.finalize();
        let mut truncated = [0u8; PEER_TICKET_BYTES];
        truncated.copy_from_slice(&digest[..PEER_TICKET_BYTES]);
        encode_base32_10(&truncated)
    }

    pub(crate) fn origin_url(&self, peer_http_base: &str, storage_key: &str) -> Option<String> {
        if !is_valid_dns_label(storage_key) || storage_key.len() + 1 + PEER_TICKET_LEN > 63 {
            return None;
        }
        let label = format!("{storage_key}-{}", self.ticket_for(storage_key));
        module_origin_url(peer_http_base, &label)
    }

    pub(crate) fn verify_subdomain<'a>(&self, label: &'a str) -> Option<&'a str> {
        let (storage_key, ticket) = label.rsplit_once('-')?;
        if ticket.len() != PEER_TICKET_LEN || !is_valid_dns_label(storage_key) {
            return None;
        }
        let expected = self.ticket_for(storage_key);
        ct_eq(ticket.as_bytes(), expected.as_bytes()).then_some(storage_key)
    }
}

#[derive(Clone)]
pub(crate) struct CentralProxy {
    base_url: Arc<str>,
    credential: PeerCredential,
}

impl std::fmt::Debug for CentralProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CentralProxy")
            .field("base_url", &self.base_url)
            .field("credential", &"<redacted>")
            .finish()
    }
}

impl CentralProxy {
    pub(crate) fn new(base_url: impl AsRef<str>, credential: PeerCredential) -> Self {
        Self {
            base_url: Arc::from(base_url.as_ref().trim_end_matches('/')),
            credential,
        }
    }
}

#[derive(Clone)]
pub(crate) enum GatewayMode {
    Central(CentralApex),
    Peer {
        gate: PeerHttpGate,
        central_proxy: Option<CentralProxy>,
    },
}

#[derive(Clone)]
struct HttpState {
    mode: GatewayMode,
    resolve_http_handler: HttpHandlerResolver,
}

/// Binds the requested address and, when binding IPv4 loopback or unspecified,
/// pairs it with an IPv6 loopback listener on the same port so `*.localhost`
/// resolves reliably on dual-stack hosts.
pub(crate) async fn bind_http_listeners(
    bind: SocketAddr,
) -> Result<(Vec<TcpListener>, SocketAddr), String> {
    let listener = TcpListener::bind(bind)
        .await
        .map_err(|err| format!("failed to bind {bind}: {err}"))?;
    let bound_addr = listener
        .local_addr()
        .map_err(|err| format!("failed to inspect bound addr {bind}: {err}"))?;
    let mut listeners = vec![listener];
    if matches!(
        bound_addr.ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    ) && let Ok(v6) = TcpListener::bind(SocketAddr::new(
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        bound_addr.port(),
    ))
    .await
    {
        listeners.push(v6);
    }
    Ok((listeners, bound_addr))
}

pub(crate) struct KernelHttpServer {
    shutdown_tx: Option<watch::Sender<bool>>,
    tasks: Vec<AbortHandle>,
}

impl KernelHttpServer {
    pub(crate) fn spawn(
        listeners: Vec<TcpListener>,
        mode: GatewayMode,
        resolve_http_handler: HttpHandlerResolver,
    ) -> Self {
        let state = HttpState {
            mode,
            resolve_http_handler,
        };
        let app = Router::new().fallback(dispatch_request).with_state(state);

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks = Vec::with_capacity(listeners.len());
        for listener in listeners {
            let app = app.clone();
            let mut rx = shutdown_rx.clone();
            let handle = tokio::spawn(async move {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = rx.wait_for(|done| *done).await;
                    })
                    .await;
            })
            .abort_handle();
            tasks.push(handle);
        }
        Self {
            shutdown_tx: Some(shutdown_tx),
            tasks,
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        for handle in self.tasks.drain(..) {
            handle.abort();
        }
    }
}

impl Drop for KernelHttpServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn proxy_http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            ensure_rustls_provider();
            reqwest::Client::builder()
                .connect_timeout(PROXY_CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(8)
                .build()
                .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn dispatch_request(State(state): State<HttpState>, req: AxumRequest) -> Response<Body> {
    let host_subdomain = match extract_request_subdomain(&req) {
        Ok(sub) => sub,
        Err(status) => return empty_status(status),
    };

    match &state.mode {
        GatewayMode::Central(apex) => {
            dispatch_central(&state, apex, host_subdomain.as_deref(), req).await
        }
        GatewayMode::Peer {
            gate,
            central_proxy,
        } => {
            dispatch_peer(
                &state,
                gate,
                central_proxy.as_ref(),
                host_subdomain.as_deref(),
                req,
            )
            .await
        }
    }
}

fn extract_request_subdomain(req: &AxumRequest) -> Result<Option<String>, StatusCode> {
    let host_header = match req.headers().get(header::HOST) {
        Some(raw) => Some(raw.to_str().map_err(|_| StatusCode::BAD_REQUEST)?),
        None => req.uri().authority().map(|a| a.as_str()),
    };
    let Some(host) = host_header else {
        return Ok(None);
    };
    extract_module_subdomain(host).map_err(|_| StatusCode::BAD_REQUEST)
}

fn extract_ride_module_header(headers: &HeaderMap) -> Result<Option<String>, StatusCode> {
    let mut values = headers.get_all(RIDE_MODULE_HEADER).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let raw = first.to_str().map_err(|_| StatusCode::BAD_REQUEST)?.trim();
    if !is_valid_dns_label(raw) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Some(raw.to_string()))
}

async fn dispatch_central(
    state: &HttpState,
    apex: &CentralApex,
    host_subdomain: Option<&str>,
    req: AxumRequest,
) -> Response<Body> {
    let Some(token) = bearer_token(req.headers()) else {
        return empty_status(StatusCode::UNAUTHORIZED);
    };
    if !apex.auth.verify_bearer(token) {
        return empty_status(StatusCode::UNAUTHORIZED);
    }

    let header_module = match extract_ride_module_header(req.headers()) {
        Ok(sk) => sk,
        Err(status) => return empty_status(status),
    };
    let target_module = match (header_module.as_deref(), host_subdomain) {
        (Some(from_hdr), Some(from_host)) if from_hdr != from_host => {
            return empty_status(StatusCode::BAD_REQUEST);
        }
        (Some(sk), _) | (None, Some(sk)) => Some(sk),
        (None, None) => None,
    };
    if let Some(storage_key) = target_module {
        return dispatch_local_module_http(state, storage_key, req).await;
    }

    let path = req.uri().path();
    if path == "/zenoh" && req.method() == Method::GET {
        return match WebSocketUpgrade::from_request(req, state).await {
            Ok(ws) => {
                let internal_url = apex.internal_zenoh_ws_url.clone();
                ws.on_upgrade(move |socket| bridge_axum_to_zenoh(socket, internal_url))
                    .into_response()
            }
            Err(rejection) => rejection.into_response(),
        };
    }
    if req.method() == Method::GET
        && let Some(sha256) = path.strip_prefix("/blobs/")
        && !sha256.is_empty()
        && !sha256.contains('/')
    {
        return handle_blob(apex, sha256).await;
    }
    empty_status(StatusCode::NOT_FOUND)
}

async fn dispatch_peer(
    state: &HttpState,
    gate: &PeerHttpGate,
    central_proxy: Option<&CentralProxy>,
    host_subdomain: Option<&str>,
    req: AxumRequest,
) -> Response<Body> {
    let Some(label) = host_subdomain else {
        return empty_status(StatusCode::NOT_FOUND);
    };
    let Some(storage_key) = gate.verify_subdomain(label) else {
        return empty_status(StatusCode::UNAUTHORIZED);
    };
    if !matches!(
        req.method(),
        &Method::GET | &Method::HEAD | &Method::OPTIONS
    ) && req.headers().get_all("sec-fetch-site").iter().any(|v| {
        v.to_str()
            .map_or(true, |s| s.trim().eq_ignore_ascii_case("cross-site"))
    }) {
        return empty_status(StatusCode::FORBIDDEN);
    }

    if let Some(module) = (state.resolve_http_handler)(storage_key) {
        return invoke_module_http(module, req).await;
    }
    if let Some(proxy) = central_proxy {
        return proxy_to_central(proxy, storage_key, req).await;
    }
    empty_status(StatusCode::NOT_FOUND)
}

async fn dispatch_local_module_http(
    state: &HttpState,
    storage_key: &str,
    req: AxumRequest,
) -> Response<Body> {
    let Some(module) = (state.resolve_http_handler)(storage_key) else {
        return empty_status(StatusCode::NOT_FOUND);
    };
    invoke_module_http(module, req).await
}

async fn invoke_module_http(module: Arc<dyn BusModule>, mut req: AxumRequest) -> Response<Body> {
    req.headers_mut().remove(header::AUTHORIZATION);
    req.headers_mut().remove(RIDE_MODULE_HEADER);
    match module.handle_http(req).await {
        Ok(resp) => resp,
        Err(err) => {
            let (status, message) = match err {
                crate::wasm::HttpDispatchError::Unavailable(msg) => {
                    (StatusCode::SERVICE_UNAVAILABLE, msg)
                }
                crate::wasm::HttpDispatchError::BadGateway(msg) => (StatusCode::BAD_GATEWAY, msg),
            };
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(Body::from(message))
                .unwrap_or_else(|_| empty_status(status))
        }
    }
}

fn build_proxy_target_url(base_url: &str, path_and_query: &str) -> Result<url::Url, StatusCode> {
    let base = url::Url::parse(base_url).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let path_part = path_and_query
        .split_once('?')
        .map_or(path_and_query, |(p, _)| p);
    if !path_part.starts_with('/') {
        return Err(StatusCode::BAD_REQUEST);
    }
    let path_lower = path_part.to_ascii_lowercase();
    if path_lower.contains('\\')
        || path_lower.contains("%5c")
        || path_lower.contains('\0')
        || path_lower.contains("%00")
        || path_lower
            .split('/')
            .any(|seg| matches!(seg, ".." | ".%2e" | "%2e." | "%2e%2e"))
    {
        return Err(StatusCode::BAD_REQUEST);
    }

    let raw = format!("{}{path_and_query}", base_url.trim_end_matches('/'));
    let target = url::Url::parse(&raw).map_err(|_| StatusCode::BAD_REQUEST)?;
    if target.scheme() != base.scheme()
        || target.host() != base.host()
        || target.port_or_known_default() != base.port_or_known_default()
        || target.username() != base.username()
        || target.password() != base.password()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let base_prefix = base.path().trim_end_matches('/');
    if !base_prefix.is_empty()
        && target.path() != base_prefix
        && !target.path().starts_with(&format!("{base_prefix}/"))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(target)
}

async fn proxy_to_central(
    proxy: &CentralProxy,
    storage_key: &str,
    req: AxumRequest,
) -> Response<Body> {
    let Ok(client) = proxy_http_client() else {
        return empty_status(StatusCode::BAD_GATEWAY);
    };
    let Ok(token) = proxy.credential.bearer_token() else {
        return empty_status(StatusCode::UNAUTHORIZED);
    };
    let Ok(auth_value) = HeaderValue::from_str(&format!("Bearer {token}")) else {
        return empty_status(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let Ok(mod_value) = HeaderValue::from_str(storage_key) else {
        return empty_status(StatusCode::BAD_REQUEST);
    };

    let (parts, body) = req.into_parts();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let target_url = match build_proxy_target_url(&proxy.base_url, path_and_query) {
        Ok(url) => url,
        Err(status) => return empty_status(status),
    };

    let has_body = body.size_hint().exact() != Some(0);
    let conn_tokens = connection_header_tokens(&parts.headers);
    let mut forwarded_headers = HeaderMap::new();
    for (name, value) in &parts.headers {
        let lower = name.as_str();
        if is_hop_by_hop_header(lower, &conn_tokens)
            || lower == "host"
            || lower == "authorization"
            || lower == RIDE_MODULE_HEADER
            || (has_body && lower == "content-length")
        {
            continue;
        }
        forwarded_headers.append(name.clone(), value.clone());
    }
    forwarded_headers.insert(header::AUTHORIZATION, auth_value);
    forwarded_headers.insert(HeaderName::from_static(RIDE_MODULE_HEADER), mod_value);

    let mut builder = client
        .request(parts.method, target_url)
        .headers(forwarded_headers);
    if has_body {
        builder = builder.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }

    let upstream = match builder.send().await {
        Ok(resp) => resp,
        Err(_) => return empty_status(StatusCode::BAD_GATEWAY),
    };

    let status = upstream.status();
    let resp_conn_tokens = connection_header_tokens(upstream.headers());
    let mut out = Response::builder().status(status);
    for (name, value) in upstream.headers() {
        if is_hop_by_hop_header(name.as_str(), &resp_conn_tokens) {
            continue;
        }
        out = out.header(name.clone(), value.clone());
    }
    out.body(Body::from_stream(upstream.bytes_stream()))
        .unwrap_or_else(|_| empty_status(StatusCode::BAD_GATEWAY))
}

fn connection_header_tokens(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect()
}

fn is_hop_by_hop_header(name_lower: &str, connection_tokens: &[String]) -> bool {
    matches!(
        name_lower,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    ) || connection_tokens.iter().any(|t| t == name_lower)
}

async fn bridge_axum_to_zenoh(peer_ws: WebSocket, internal_url: String) {
    let Ok((zenoh_ws, _)) = connect_async(&internal_url).await else {
        return;
    };
    let (mut peer_tx, mut peer_rx) = peer_ws.split();
    let (mut zenoh_tx, mut zenoh_rx) = zenoh_ws.split();

    let (pong_tx, mut pong_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);

    let c2z = async {
        while let Some(msg) = peer_rx.next().await {
            match msg {
                Ok(AxumWsMessage::Binary(data)) => {
                    if zenoh_tx
                        .send(TungMessage::Binary(data.to_vec()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(AxumWsMessage::Ping(payload)) => {
                    let _ = pong_tx.try_send(payload.to_vec());
                }
                Ok(AxumWsMessage::Pong(_) | AxumWsMessage::Text(_)) => {}
                Ok(AxumWsMessage::Close(_)) => {
                    let _ = zenoh_tx.send(TungMessage::Close(None)).await;
                    break;
                }
                Err(_) => break,
            }
        }
        let _ = zenoh_tx.close().await;
    };

    let z2c = async {
        loop {
            tokio::select! {
                Some(payload) = pong_rx.recv() => {
                    if peer_tx.send(AxumWsMessage::Pong(payload.into())).await.is_err() {
                        break;
                    }
                }
                next = zenoh_rx.next() => match next {
                    Some(Ok(TungMessage::Binary(data))) => {
                        if peer_tx.send(AxumWsMessage::Binary(data.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(TungMessage::Close(_))) => {
                        let _ = peer_tx.send(AxumWsMessage::Close(None)).await;
                        break;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
            }
        }
        let _ = peer_tx.close().await;
    };

    tokio::select! {
        _ = c2z => {}
        _ = z2c => {}
    }
}

async fn handle_blob(apex: &CentralApex, sha256: &str) -> Response<Body> {
    if !is_valid_sha256_hex(sha256) {
        return empty_status(StatusCode::BAD_REQUEST);
    }
    let reader = Arc::clone(&apex.read_blob);
    let sha_owned = sha256.to_string();
    let result = tokio::task::spawn_blocking(move || reader(&sha_owned)).await;
    match result {
        Ok(Ok(Some(bytes))) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, bytes.len().to_string())
            .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
            .header("X-Content-Type-Options", "nosniff")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| empty_status(StatusCode::INTERNAL_SERVER_ERROR)),
        Ok(Ok(None)) => empty_status(StatusCode::NOT_FOUND),
        Ok(Err(_)) | Err(_) => empty_status(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let raw = first.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty() && !token.chars().any(char::is_whitespace)).then_some(token)
}

fn encode_base32_10(bytes: &[u8; PEER_TICKET_BYTES]) -> String {
    let mut out = String::with_capacity(PEER_TICKET_LEN);
    for chunk in bytes.as_chunks::<5>().0 {
        let v = ((chunk[0] as u64) << 32)
            | ((chunk[1] as u64) << 24)
            | ((chunk[2] as u64) << 16)
            | ((chunk[3] as u64) << 8)
            | (chunk[4] as u64);
        for shift in (0..8).rev() {
            out.push(BASE32_ALPHABET[((v >> (shift * 5)) & 0x1f) as usize] as char);
        }
    }
    out
}

fn empty_status(status: StatusCode) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::empty())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::RidePaths;
    use crate::wasm::{HttpDispatchError, HttpRequest, HttpResponse, ModuleManifest};
    use futures::future::BoxFuture;
    use http_body_util::BodyExt;

    struct StubHttpModule;

    impl BusModule for StubHttpModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("local/stub-http")
        }

        fn handles_http(&self) -> bool {
            true
        }

        fn handle_http(
            &self,
            req: HttpRequest,
        ) -> BoxFuture<'_, Result<HttpResponse, HttpDispatchError>> {
            Box::pin(async move {
                if req.uri().path() == "/draining" {
                    return Err(HttpDispatchError::Unavailable(
                        "module `local/stub-http` is draining".into(),
                    ));
                }
                if req.uri().path() == "/sse" {
                    let stream = futures::stream::iter(vec![
                        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                            b"event: ping\ndata: one\n\n",
                        )),
                        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                            b"event: ping\ndata: two\n\n",
                        )),
                    ]);
                    return Ok(Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap());
                }
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let has_auth = req.headers().contains_key(header::AUTHORIZATION);
                let has_mod_hdr = req.headers().contains_key(RIDE_MODULE_HEADER);
                let body_bytes = req
                    .into_body()
                    .collect()
                    .await
                    .map_err(|e| HttpDispatchError::BadGateway(e.to_string()))?
                    .to_bytes();
                let body = format!(
                    "{method} {uri} auth={has_auth} mod_hdr={has_mod_hdr} {}",
                    String::from_utf8_lossy(&body_bytes)
                );
                Ok(Response::builder()
                    .status(StatusCode::CREATED)
                    .header("x-module", "stub")
                    .body(Body::from(body))
                    .unwrap())
            })
        }
    }

    fn central_test_state() -> (tempfile::TempDir, HttpState, String) {
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthGate::open(&RidePaths::new(tmp.path())).unwrap();
        let bearer = format!("Bearer {}", auth.home_token());
        let http_mod: Arc<dyn BusModule> = Arc::new(StubHttpModule);
        let state = HttpState {
            mode: GatewayMode::Central(CentralApex {
                auth,
                internal_zenoh_ws_url: "ws://127.0.0.1:1".into(),
                read_blob: Arc::new(|_| Ok(Some(b"wasm-bytes".to_vec()))),
            }),
            resolve_http_handler: Arc::new(move |sk| {
                (sk == "dyn--0123456789ab").then(|| Arc::clone(&http_mod))
            }),
        };
        (tmp, state, bearer)
    }

    #[tokio::test]
    async fn central_gateway_enforces_bearer_and_strips_credentials() {
        let (_tmp, state, bearer) = central_test_state();

        // 1. Every Central endpoint rejects unauthenticated or bad-token requests with 401.
        for (uri, host, mod_hdr) in [
            ("/zenoh", "127.0.0.1:17433", None),
            (
                "/blobs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "127.0.0.1:17433",
                None,
            ),
            ("/api/v1/echo", "dyn--0123456789ab.localhost:17433", None),
            ("/api/v1/echo", "127.0.0.1:17433", Some("dyn--0123456789ab")),
        ] {
            for auth_hdr in [None, Some("Bearer wrong-token")] {
                let mut b = AxumRequest::builder()
                    .method(Method::GET)
                    .uri(uri)
                    .header(header::HOST, host);
                if let Some(auth) = auth_hdr {
                    b = b.header(header::AUTHORIZATION, auth);
                }
                if let Some(sk) = mod_hdr {
                    b = b.header(RIDE_MODULE_HEADER, sk);
                }
                let resp =
                    dispatch_request(State(state.clone()), b.body(Body::empty()).unwrap()).await;
                assert_eq!(
                    resp.status(),
                    StatusCode::UNAUTHORIZED,
                    "uri={uri} host={host} auth={auth_hdr:?}"
                );
            }
        }

        // 2. Authenticated subdomain dispatch strips Authorization & X-Ride-Module.
        let req = AxumRequest::builder()
            .method(Method::POST)
            .uri("/api/v1/echo?a=1")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::from("hello"))
            .unwrap();
        let resp = dispatch_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert_eq!(resp.headers().get("x-module").unwrap(), "stub");
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            bytes,
            &b"POST /api/v1/echo?a=1 auth=false mod_hdr=false hello"[..]
        );

        // 3. Authenticated X-Ride-Module header dispatch works on apex hosts too.
        let hdr_req = AxumRequest::builder()
            .method(Method::POST)
            .uri("/api/v1/proxied")
            .header(header::HOST, "ride.example.com")
            .header(header::AUTHORIZATION, &bearer)
            .header(RIDE_MODULE_HEADER, "dyn--0123456789ab")
            .body(Body::from("via-header"))
            .unwrap();
        let resp = dispatch_request(State(state), hdr_req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            bytes,
            &b"POST /api/v1/proxied auth=false mod_hdr=false via-header"[..]
        );
    }

    #[tokio::test]
    async fn central_gateway_rejects_bad_headers_and_non_http_modules() {
        let (_tmp, state, bearer) = central_test_state();

        // 1. Conflicting X-Ride-Module fails closed with 400.
        let conflict = AxumRequest::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .header(header::AUTHORIZATION, &bearer)
            .header(RIDE_MODULE_HEADER, "other--0123456789ab")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(state.clone()), conflict)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );

        // 2. Trailing-dot FQDN routes to the module origin; draining returns 503.
        let fqdn_req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/fqdn")
            .header(header::HOST, "dyn--0123456789ab.localhost.:17433")
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(state.clone()), fqdn_req)
                .await
                .status(),
            StatusCode::CREATED
        );
        let draining_req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/draining")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(state.clone()), draining_req)
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        // 3. Unknown or non-HTTP module returns 404 (no kernel static fallback) and never reaches apex.
        for unknown_host in ["unknown.localhost:17433", "unknown.localhost.:17433"] {
            let probe_blob = AxumRequest::builder()
                .method(Method::GET)
                .uri("/blobs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .header(header::HOST, unknown_host)
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap();
            let resp = dispatch_request(State(state.clone()), probe_blob).await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "host=`{unknown_host}`"
            );
        }

        // 4. Malformed Host headers fail closed with 400 Bad Request instead of falling to apex.
        for bad_host in [
            "bad host:17433",
            "dyn--0123456789ab.localhost:abc",
            "foo..bar:17433",
            "",
        ] {
            let req = AxumRequest::builder()
                .method(Method::GET)
                .uri("/blobs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .header(header::HOST, bad_host)
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap();
            let resp = dispatch_request(State(state.clone()), req).await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "host=`{bad_host}`");
        }
    }

    #[tokio::test]
    async fn peer_gateway_verifies_mac_ticket_blocks_cross_site_and_proxies_to_central() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let auth = AuthGate::open(&paths).unwrap();
        let credential = PeerCredential::key(&paths).unwrap();

        // Spawn a real Central HTTP gateway hosting only `central-mod--0123456789ab`.
        let central_mod: Arc<dyn BusModule> = Arc::new(StubHttpModule);
        let (central_listeners, central_addr) =
            bind_http_listeners(SocketAddr::from(([127, 0, 0, 1], 0)))
                .await
                .unwrap();
        let _central_server = KernelHttpServer::spawn(
            central_listeners,
            GatewayMode::Central(CentralApex {
                auth,
                internal_zenoh_ws_url: "ws://127.0.0.1:1".into(),
                read_blob: Arc::new(|_| Ok(None)),
            }),
            Arc::new(move |sk| {
                (sk == "central-mod--0123456789ab").then(|| Arc::clone(&central_mod))
            }),
        );
        let central_base = crate::locator::local_locator(central_addr.port());

        // Construct Peer gateway hosting `local-mod--0123456789ab` locally + proxying others to Central.
        let gate = PeerHttpGate::new();
        let local_mod: Arc<dyn BusModule> = Arc::new(StubHttpModule);
        let peer_state = HttpState {
            mode: GatewayMode::Peer {
                gate: gate.clone(),
                central_proxy: Some(CentralProxy::new(&central_base, credential)),
            },
            resolve_http_handler: Arc::new(move |sk| {
                (sk == "local-mod--0123456789ab").then(|| Arc::clone(&local_mod))
            }),
        };

        let local_sk = "local-mod--0123456789ab";
        let central_sk = "central-mod--0123456789ab";
        let local_ticket = gate.ticket_for(local_sk);
        let central_ticket = gate.ticket_for(central_sk);
        assert_eq!(local_ticket.len(), PEER_TICKET_LEN);
        assert_ne!(local_ticket, central_ticket);

        // Origin URL fits within RFC 1123 63-byte DNS label limit even for max-length storage_key.
        let max_sk = format!("{}--0123456789ab", "a".repeat(32));
        let max_origin = gate
            .origin_url("http://127.0.0.1:18080", &max_sk)
            .expect("max storage_key origin");
        let label = max_origin
            .strip_prefix("http://")
            .unwrap()
            .split('.')
            .next()
            .unwrap();
        assert_eq!(label.len(), 63);
        assert_eq!(gate.verify_subdomain(label), Some(max_sk.as_str()));

        // 1. Missing ticket, wrong ticket, and cross-module ticket replay all return 401.
        for bad_host in [
            format!("{local_sk}.localhost:18080"),
            format!("{local_sk}-aaaaaaaaaaaaaaaa.localhost:18080"),
            format!("{central_sk}-{local_ticket}.localhost:18080"),
        ] {
            let req = AxumRequest::builder()
                .method(Method::GET)
                .uri("/ping")
                .header(header::HOST, &bad_host)
                .body(Body::empty())
                .unwrap();
            let resp = dispatch_request(State(peer_state.clone()), req).await;
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "host={bad_host}");
        }

        // 2. Cross-site POST returns 403 even with a valid ticket, while GET is allowed (iframe load).
        let cross_post = AxumRequest::builder()
            .method(Method::POST)
            .uri("/mutate")
            .header(
                header::HOST,
                format!("{local_sk}-{local_ticket}.localhost:18080"),
            )
            .header("sec-fetch-site", "cross-site")
            .body(Body::from("x"))
            .unwrap();
        assert_eq!(
            dispatch_request(State(peer_state.clone()), cross_post)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );

        let cross_get = AxumRequest::builder()
            .method(Method::GET)
            .uri("/index")
            .header(
                header::HOST,
                format!("{local_sk}-{local_ticket}.localhost:18080"),
            )
            .header("sec-fetch-site", "cross-site")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(peer_state.clone()), cross_get)
                .await
                .status(),
            StatusCode::CREATED
        );

        // 3. Valid ticket for local module dispatches locally and strips Authorization.
        let local_req = AxumRequest::builder()
            .method(Method::POST)
            .uri("/local")
            .header(
                header::HOST,
                format!("{local_sk}-{local_ticket}.localhost:18080"),
            )
            .header(header::AUTHORIZATION, "Bearer leaked")
            .body(Body::from("body"))
            .unwrap();
        let resp = dispatch_request(State(peer_state.clone()), local_req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, &b"POST /local auth=false mod_hdr=false body"[..]);

        // 4. Valid ticket for Central-only module transparently reverse-proxies with Bearer + X-Ride-Module.
        let proxy_req = AxumRequest::builder()
            .method(Method::POST)
            .uri("/api/central?k=v")
            .header(
                header::HOST,
                format!("{central_sk}-{central_ticket}.localhost:18080"),
            )
            .body(Body::from("proxied-payload"))
            .unwrap();
        let resp = dispatch_request(State(peer_state.clone()), proxy_req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert_eq!(resp.headers().get("x-module").unwrap(), "stub");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            body,
            &b"POST /api/central?k=v auth=false mod_hdr=false proxied-payload"[..]
        );

        // 5. SSE streaming through the Peer -> Central reverse proxy preserves content-type & chunks.
        let sse_req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/sse")
            .header(
                header::HOST,
                format!("{central_sk}-{central_ticket}.localhost:18080"),
            )
            .body(Body::empty())
            .unwrap();
        let resp = dispatch_request(State(peer_state), sse_req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/event-stream"
        );
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            body,
            &b"event: ping\ndata: one\n\nevent: ping\ndata: two\n\n"[..]
        );
    }

    #[tokio::test]
    async fn proxy_target_url_blocks_subpath_escape_and_header_smuggling() {
        // 1. Pure URL prefix confinement for subpath-mounted Central.
        let ok = build_proxy_target_url("https://ride.example.com/sub", "/api/v1/echo?k=v")
            .expect("valid subpath target");
        assert_eq!(ok.as_str(), "https://ride.example.com/sub/api/v1/echo?k=v");
        let root = build_proxy_target_url("https://ride.example.com/sub", "/").expect("root ok");
        assert_eq!(root.as_str(), "https://ride.example.com/sub/");
        for evil in [
            "/../other",
            "/a/../../other",
            "/..\\other",
            "/%2e%2e/other",
            "/%2E%2E/other",
            "/%5c../other",
            "@evil.example.com/steal",
        ] {
            assert_eq!(
                build_proxy_target_url("https://ride.example.com/sub", evil),
                Err(StatusCode::BAD_REQUEST),
                "evil={evil}"
            );
        }

        // 2. Live subpath proxy never forwards Bearer token on traversal attempts.
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let upstream_listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_app = Router::new().fallback(move |req: AxumRequest| {
            let hits_srv = Arc::clone(&hits_srv);
            async move {
                hits_srv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                let path = req.uri().path().to_string();
                Response::builder()
                    .status(StatusCode::OK)
                    .body(Body::from(path))
                    .unwrap()
            }
        });
        let upstream_task = tokio::spawn(async move {
            let _ = axum::serve(upstream_listener, upstream_app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let _auth = AuthGate::open(&paths).unwrap();
        let cred = PeerCredential::key(&paths).unwrap();
        let gate = PeerHttpGate::new();
        let sk = "sub-mod--0123456789ab";
        let ticket = gate.ticket_for(sk);
        let host = format!("{sk}-{ticket}.localhost:18080");
        let peer_state = HttpState {
            mode: GatewayMode::Peer {
                gate,
                central_proxy: Some(CentralProxy::new(
                    format!("http://{upstream_addr}/ride"),
                    cred,
                )),
            },
            resolve_http_handler: Arc::new(|_| None),
        };

        let valid_req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/api/ok")
            .header(header::HOST, &host)
            .body(Body::empty())
            .unwrap();
        let resp = dispatch_request(State(peer_state.clone()), valid_req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, &b"/ride/api/ok"[..]);
        assert_eq!(hits.load(std::sync::atomic::Ordering::Acquire), 1);

        for traversal in ["/../other", "/a/../../other", "/%2e%2e/other"] {
            let req = AxumRequest::builder()
                .method(Method::GET)
                .uri(traversal)
                .header(header::HOST, &host)
                .body(Body::empty())
                .unwrap();
            let resp = dispatch_request(State(peer_state.clone()), req).await;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "traversal={traversal}"
            );
        }
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::Acquire),
            1,
            "traversal attempts must never reach upstream"
        );

        // 3. Duplicate Sec-Fetch-Site with cross-site still blocks POST with 403.
        let dup_sfs = AxumRequest::builder()
            .method(Method::POST)
            .uri("/api/ok")
            .header(header::HOST, &host)
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-site", "cross-site")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(peer_state), dup_sfs).await.status(),
            StatusCode::FORBIDDEN
        );
        upstream_task.abort();

        // 4. Central rejects duplicate Authorization headers and accepts case-insensitive BEARER.
        let (_ctmp, central_state, bearer) = central_test_state();
        let token = bearer.strip_prefix("Bearer ").unwrap();
        let dup_auth = AxumRequest::builder()
            .method(Method::GET)
            .uri("/api/v1/echo")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .header(header::AUTHORIZATION, &bearer)
            .header(header::AUTHORIZATION, "Bearer second")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(central_state.clone()), dup_auth)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let upper_bearer = AxumRequest::builder()
            .method(Method::GET)
            .uri("/api/v1/echo")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .header(header::AUTHORIZATION, format!("BEARER {token}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            dispatch_request(State(central_state), upper_bearer)
                .await
                .status(),
            StatusCode::CREATED
        );
    }
}
