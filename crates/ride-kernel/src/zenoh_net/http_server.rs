//! Unified Kernel HTTP server (Axum) shared by Central and Peer runtimes:
//! - Central apex (`127.0.0.1` / `localhost` / raw IP / apex domain):
//!   - `GET /zenoh`: WebSocket bridge into the central's private loopback Zenoh router
//!   - `GET /blobs/{sha256}`: Bearer-authenticated CAS blob download (`.wasm` and `assets`)
//! - Per-module isolated origins (`<storage_key>.localhost`,
//!   `<storage_key>.<ip>.sslip.io`, `<storage_key>.<domain>`):
//!   - Full `/*` capture for any module exporting `wasi:http/handler@0.3.0`
//!   - Static `assets` file serving at `/` when the module does not export an HTTP handler

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequest, Request as AxumRequest, State};
use axum::http::{HeaderMap, Method, Response, StatusCode, header};
use axum::response::IntoResponse;
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as TungMessage;

use crate::auth::AuthGate;
use crate::foundation::is_valid_sha256_hex;
use crate::locator::extract_module_subdomain;
use crate::wasm::BusModule;

pub(crate) type BlobReader = Arc<dyn Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync>;
pub(crate) type AssetsRootResolver =
    Arc<dyn Fn(&str) -> Result<Option<PathBuf>, String> + Send + Sync>;
pub(crate) type HttpHandlerResolver = Arc<dyn Fn(&str) -> Option<Arc<dyn BusModule>> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct CentralApex {
    pub(crate) auth: AuthGate,
    pub(crate) internal_zenoh_ws_url: String,
    pub(crate) read_blob: BlobReader,
}

#[derive(Clone)]
struct HttpState {
    apex: Option<CentralApex>,
    resolve_assets_root: AssetsRootResolver,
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
        apex: Option<CentralApex>,
        resolve_assets_root: AssetsRootResolver,
        resolve_http_handler: HttpHandlerResolver,
    ) -> Self {
        let state = HttpState {
            apex,
            resolve_assets_root,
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

async fn dispatch_request(State(state): State<HttpState>, req: AxumRequest) -> Response<Body> {
    let host_header = match req.headers().get(header::HOST) {
        Some(raw) => match raw.to_str() {
            Ok(s) => Some(s),
            Err(_) => return empty_status(StatusCode::BAD_REQUEST),
        },
        None => req.uri().authority().map(|a| a.as_str()),
    };
    if let Some(host) = host_header {
        match extract_module_subdomain(host) {
            Ok(Some(storage_key)) => {
                return dispatch_module_origin(&state, &storage_key, req).await;
            }
            Ok(None) => {}
            Err(_) => return empty_status(StatusCode::BAD_REQUEST),
        }
    }

    let Some(apex) = &state.apex else {
        return empty_status(StatusCode::NOT_FOUND);
    };
    let path = req.uri().path();
    if path == "/zenoh" && req.method() == Method::GET {
        return match WebSocketUpgrade::from_request(req, &state).await {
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
        return handle_blob(apex, req.headers(), sha256).await;
    }
    empty_status(StatusCode::NOT_FOUND)
}

async fn dispatch_module_origin(
    state: &HttpState,
    storage_key: &str,
    req: AxumRequest,
) -> Response<Body> {
    if let Some(module) = (state.resolve_http_handler)(storage_key) {
        return match module.handle_http(req).await {
            Ok(resp) => resp,
            Err(err) => {
                let (status, message) = match err {
                    crate::wasm::HttpDispatchError::Unavailable(msg) => {
                        (StatusCode::SERVICE_UNAVAILABLE, msg)
                    }
                    crate::wasm::HttpDispatchError::BadGateway(msg) => {
                        (StatusCode::BAD_GATEWAY, msg)
                    }
                };
                Response::builder()
                    .status(status)
                    .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .body(Body::from(message))
                    .unwrap_or_else(|_| empty_status(status))
            }
        };
    }
    serve_module_static(state, storage_key, req.method().clone(), req.uri().path()).await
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

async fn handle_blob(apex: &CentralApex, headers: &HeaderMap, sha256: &str) -> Response<Body> {
    let Some(token) = bearer_token(headers) else {
        return empty_status(StatusCode::UNAUTHORIZED);
    };
    if !apex.auth.verify_bearer(token) {
        return empty_status(StatusCode::UNAUTHORIZED);
    }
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

async fn serve_module_static(
    state: &HttpState,
    storage_key: &str,
    method: Method,
    raw_path: &str,
) -> Response<Body> {
    if method == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .body(Body::empty())
            .unwrap_or_else(|_| empty_status(StatusCode::INTERNAL_SERVER_ERROR));
    }
    if method != Method::GET && method != Method::HEAD {
        return empty_status(StatusCode::METHOD_NOT_ALLOWED);
    }
    let resolver = Arc::clone(&state.resolve_assets_root);
    let sk_owned = storage_key.to_string();
    let root = match tokio::task::spawn_blocking(move || resolver(&sk_owned)).await {
        Ok(Ok(Some(root))) => root,
        Ok(Ok(None)) => return empty_status(StatusCode::NOT_FOUND),
        Ok(Err(_)) | Err(_) => return empty_status(StatusCode::INTERNAL_SERVER_ERROR),
    };
    let decoded = match percent_decode_path(raw_path.trim_start_matches('/')) {
        Ok(path) => path,
        Err(status) => return empty_status(status),
    };
    let rel = if decoded.is_empty() {
        "index.html"
    } else {
        decoded.as_str()
    };
    let file_path = match resolve_confined_file(&root, rel) {
        Ok(path) => path,
        Err(status) => return empty_status(status),
    };
    let Ok(bytes) = tokio::fs::read(&file_path).await else {
        return empty_status(StatusCode::NOT_FOUND);
    };
    let len = bytes.len();
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_path(&file_path))
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::CACHE_CONTROL, "no-store, must-revalidate")
        .header("X-Content-Type-Options", "nosniff")
        .body(body)
        .unwrap_or_else(|_| empty_status(StatusCode::INTERNAL_SERVER_ERROR))
}

fn percent_decode_path(raw: &str) -> Result<String, StatusCode> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(StatusCode::BAD_REQUEST);
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or(StatusCode::BAD_REQUEST)?;
            let lo = hex_nibble(bytes[i + 2]).ok_or(StatusCode::BAD_REQUEST)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| StatusCode::BAD_REQUEST)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn resolve_confined_file(root: &Path, rel_path: &str) -> Result<PathBuf, StatusCode> {
    if rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut clean = PathBuf::new();
    for component in Path::new(rel_path).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(StatusCode::FORBIDDEN);
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    let canon_root = root.canonicalize().map_err(|_| StatusCode::NOT_FOUND)?;
    let candidate = canon_root.join(&clean);
    let canon_target = candidate
        .canonicalize()
        .map_err(|_| StatusCode::NOT_FOUND)?;
    if !canon_target.starts_with(&canon_root) {
        return Err(StatusCode::FORBIDDEN);
    }
    if !canon_target.is_file() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(canon_target)
}

fn mime_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "woff2" => "font/woff2",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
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
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let body_bytes = req
                    .into_body()
                    .collect()
                    .await
                    .map_err(|e| HttpDispatchError::BadGateway(e.to_string()))?
                    .to_bytes();
                let body = format!("{method} {uri} {}", String::from_utf8_lossy(&body_bytes));
                Ok(Response::builder()
                    .status(StatusCode::CREATED)
                    .header("x-module", "stub")
                    .body(Body::from(body))
                    .unwrap())
            })
        }
    }

    #[tokio::test]
    async fn subdomain_dispatch_routes_to_http_handler_static_assets_and_isolates_apex() {
        let tmp = tempfile::tempdir().unwrap();
        let ui_dir = tmp.path().join("ui");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::write(ui_dir.join("index.html"), "<html>ok</html>").unwrap();
        let auth = AuthGate::open(&RidePaths::new(tmp.path())).unwrap();

        let root_ok = ui_dir.clone();
        let http_mod: Arc<dyn BusModule> = Arc::new(StubHttpModule);
        let state = HttpState {
            apex: Some(CentralApex {
                auth,
                internal_zenoh_ws_url: "ws://127.0.0.1:1".into(),
                read_blob: Arc::new(|_| Ok(Some(b"wasm-bytes".to_vec()))),
            }),
            resolve_assets_root: Arc::new(move |sk| {
                Ok((sk == "static--0123456789ab").then(|| root_ok.clone()))
            }),
            resolve_http_handler: Arc::new(move |sk| {
                (sk == "dyn--0123456789ab").then(|| Arc::clone(&http_mod))
            }),
        };

        // 1. Dynamic module captures any method and arbitrary path under its own origin.
        let req = AxumRequest::builder()
            .method(Method::POST)
            .uri("/api/v1/echo?a=1")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .body(Body::from("hello"))
            .unwrap();
        let resp = dispatch_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert_eq!(resp.headers().get("x-module").unwrap(), "stub");
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(bytes, &b"POST /api/v1/echo?a=1 hello"[..]);

        // 1b. Trailing-dot FQDN still routes to the module origin and never falls through.
        let fqdn_req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/fqdn")
            .header(header::HOST, "dyn--0123456789ab.localhost.:17433")
            .body(Body::empty())
            .unwrap();
        let resp = dispatch_request(State(state.clone()), fqdn_req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);

        // 1c. Unavailable handler error maps cleanly to 503 Service Unavailable.
        let draining_req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/draining")
            .header(header::HOST, "dyn--0123456789ab.localhost:17433")
            .body(Body::empty())
            .unwrap();
        let resp = dispatch_request(State(state.clone()), draining_req).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

        // 2. Static-only module serves root index.html and rejects traversal.
        let req = AxumRequest::builder()
            .method(Method::GET)
            .uri("/")
            .header(
                header::HOST,
                "static--0123456789ab.192-168-1-10.sslip.io:17433",
            )
            .body(Body::empty())
            .unwrap();
        let resp = dispatch_request(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(bytes, &b"<html>ok</html>"[..]);

        let traversal = AxumRequest::builder()
            .method(Method::GET)
            .uri("/%2e%2e%2fsecret")
            .header(header::HOST, "static--0123456789ab.localhost:17433")
            .body(Body::empty())
            .unwrap();
        let resp = dispatch_request(State(state.clone()), traversal).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 3. Unknown module subdomain (including trailing-dot FQDN) never reaches apex (/blobs/*).
        for unknown_host in ["unknown.localhost:17433", "unknown.localhost.:17433"] {
            let probe_blob = AxumRequest::builder()
                .method(Method::GET)
                .uri("/blobs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .header(header::HOST, unknown_host)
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
                .body(Body::empty())
                .unwrap();
            let resp = dispatch_request(State(state.clone()), req).await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "host=`{bad_host}`");
        }
    }
}
