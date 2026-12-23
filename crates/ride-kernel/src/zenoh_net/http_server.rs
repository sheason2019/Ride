//! Single-port daemon HTTP server hosting:
//! - `GET /zenoh`: WebSocket bridge into the daemon's private loopback Zenoh router
//! - `GET /blobs/{sha256}`: Bearer-authenticated `.wasm` CAS blob download
//! - `GET /mods/{ticket}/{storage_key}[/{*path}]`: ticket-gated module static assets
//!   with per-module CSP isolation for direct Tauri WebView iframe loading.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{any, get};
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as TungMessage;

use crate::auth::AuthGate;
use crate::foundation::is_valid_sha256_hex;

pub(crate) type BlobReader = Arc<dyn Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync>;
pub(crate) type AssetsRootResolver =
    Arc<dyn Fn(&str) -> Result<Option<PathBuf>, String> + Send + Sync>;

#[derive(Clone)]
struct HttpState {
    auth: AuthGate,
    internal_zenoh_ws_url: String,
    read_blob: BlobReader,
    resolve_assets_root: AssetsRootResolver,
}

pub(crate) struct DaemonHttpServer {
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: AbortHandle,
}

impl DaemonHttpServer {
    pub(crate) fn spawn(
        listener: TcpListener,
        auth: AuthGate,
        internal_zenoh_ws_url: String,
        read_blob: BlobReader,
        resolve_assets_root: AssetsRootResolver,
    ) -> Self {
        let state = HttpState {
            auth,
            internal_zenoh_ws_url,
            read_blob,
            resolve_assets_root,
        };
        let app = Router::new()
            .route("/zenoh", get(handle_zenoh_ws))
            .route("/blobs/{sha256}", get(handle_blob))
            .route("/mods/{ticket}/{storage_key}", any(handle_mod_root))
            .route("/mods/{ticket}/{storage_key}/", any(handle_mod_root))
            .route("/mods/{ticket}/{storage_key}/{*path}", any(handle_mod_file))
            .with_state(state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        })
        .abort_handle();
        Self {
            shutdown_tx: Some(shutdown_tx),
            task,
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

impl Drop for DaemonHttpServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn handle_zenoh_ws(
    ws: WebSocketUpgrade,
    State(state): State<HttpState>,
) -> impl IntoResponse {
    let internal_url = state.internal_zenoh_ws_url;
    ws.on_upgrade(move |socket| bridge_axum_to_zenoh(socket, internal_url))
}

async fn bridge_axum_to_zenoh(client_ws: WebSocket, internal_url: String) {
    let Ok((zenoh_ws, _)) = connect_async(&internal_url).await else {
        return;
    };
    let (mut client_tx, mut client_rx) = client_ws.split();
    let (mut zenoh_tx, mut zenoh_rx) = zenoh_ws.split();

    let (pong_tx, mut pong_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);

    let c2z = async {
        while let Some(msg) = client_rx.next().await {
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
                    if client_tx.send(AxumWsMessage::Pong(payload.into())).await.is_err() {
                        break;
                    }
                }
                next = zenoh_rx.next() => match next {
                    Some(Ok(TungMessage::Binary(data))) => {
                        if client_tx.send(AxumWsMessage::Binary(data.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(TungMessage::Close(_))) => {
                        let _ = client_tx.send(AxumWsMessage::Close(None)).await;
                        break;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
            }
        }
        let _ = client_tx.close().await;
    };

    tokio::select! {
        _ = c2z => {}
        _ = z2c => {}
    }
}

async fn handle_blob(
    State(state): State<HttpState>,
    headers: HeaderMap,
    AxumPath(sha256): AxumPath<String>,
) -> Response<Body> {
    let Some(token) = bearer_token(&headers) else {
        return empty_status(StatusCode::UNAUTHORIZED);
    };
    if !state.auth.verify_bearer(token) {
        return empty_status(StatusCode::UNAUTHORIZED);
    }
    if !is_valid_sha256_hex(&sha256) {
        return empty_status(StatusCode::BAD_REQUEST);
    }
    let reader = Arc::clone(&state.read_blob);
    let result = tokio::task::spawn_blocking(move || reader(&sha256)).await;
    match result {
        Ok(Ok(Some(bytes))) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/wasm")
            .header(header::CONTENT_LENGTH, bytes.len().to_string())
            .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
            .header("X-Content-Type-Options", "nosniff")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| empty_status(StatusCode::INTERNAL_SERVER_ERROR)),
        Ok(Ok(None)) => empty_status(StatusCode::NOT_FOUND),
        Ok(Err(_)) | Err(_) => empty_status(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn handle_mod_root(
    State(state): State<HttpState>,
    method: Method,
    headers: HeaderMap,
    AxumPath((ticket, storage_key)): AxumPath<(String, String)>,
) -> Response<Body> {
    serve_mod_asset(&state, method, &headers, &ticket, &storage_key, "").await
}

async fn handle_mod_file(
    State(state): State<HttpState>,
    method: Method,
    headers: HeaderMap,
    AxumPath((ticket, storage_key, rel_path)): AxumPath<(String, String, String)>,
) -> Response<Body> {
    serve_mod_asset(&state, method, &headers, &ticket, &storage_key, &rel_path).await
}

async fn serve_mod_asset(
    state: &HttpState,
    method: Method,
    headers: &HeaderMap,
    ticket: &str,
    storage_key: &str,
    rel_path: &str,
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
    if !state.auth.verify_asset_ticket(ticket) || !is_safe_segment(storage_key) {
        return empty_status(StatusCode::FORBIDDEN);
    }
    let resolver = Arc::clone(&state.resolve_assets_root);
    let sk_owned = storage_key.to_string();
    let root = match tokio::task::spawn_blocking(move || resolver(&sk_owned)).await {
        Ok(Ok(Some(root))) => root,
        Ok(Ok(None)) => return empty_status(StatusCode::NOT_FOUND),
        Ok(Err(_)) | Err(_) => return empty_status(StatusCode::INTERNAL_SERVER_ERROR),
    };
    let rel = if rel_path.is_empty() {
        "index.html"
    } else {
        rel_path
    };
    let file_path = match resolve_confined_file(&root, rel) {
        Ok(path) => path,
        Err(status) => return empty_status(status),
    };
    let is_html = file_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    let csp = if is_html {
        match extract_safe_host(headers) {
            Some(host) => Some(build_mod_html_csp(&host, ticket, storage_key)),
            None => return empty_status(StatusCode::BAD_REQUEST),
        }
    } else {
        None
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
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_path(&file_path))
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "no-store, must-revalidate")
        .header("X-Content-Type-Options", "nosniff");
    if let Some(csp) = csp {
        let Ok(val) = HeaderValue::from_str(&csp) else {
            return empty_status(StatusCode::INTERNAL_SERVER_ERROR);
        };
        builder = builder.header("Content-Security-Policy", val);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| empty_status(StatusCode::INTERNAL_SERVER_ERROR))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extract_safe_host(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?.trim();
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
    {
        return None;
    }
    let parsed = url::Url::parse(&format!("http://{host}")).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.host_str().is_none()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(host.to_string())
}

pub(crate) fn build_mod_html_csp(host: &str, ticket: &str, storage_key: &str) -> String {
    let prefix = format!(
        "http://{host}/mods/{ticket}/{storage_key}/ https://{host}/mods/{ticket}/{storage_key}/"
    );
    let dev_ancestors = if cfg!(debug_assertions) {
        " http://localhost:1420 http://127.0.0.1:1420"
    } else {
        ""
    };
    format!(
        "default-src 'none'; \
         script-src {prefix}; \
         style-src 'unsafe-inline' {prefix}; \
         img-src {prefix} asset: https://asset.localhost http://asset.localhost data: blob:; \
         font-src {prefix} data:; \
         media-src {prefix} asset: https://asset.localhost http://asset.localhost data: blob:; \
         connect-src 'none'; \
         frame-ancestors 'self' tauri://localhost https://tauri.localhost http://tauri.localhost{dev_ancestors}"
    )
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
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
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::empty())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::RidePaths;

    fn make_headers(host: Option<&str>) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(h) = host {
            map.insert(header::HOST, HeaderValue::from_str(h).unwrap());
        }
        map
    }

    #[test]
    fn extract_safe_host_allowlists_authorities_and_rejects_csp_injection() {
        for ok in [
            "127.0.0.1:17433",
            "localhost:17433",
            "ride.example.com",
            "ride.example.com:8443",
            "[::1]:8443",
            "[::1]",
        ] {
            assert_eq!(
                extract_safe_host(&make_headers(Some(ok))).as_deref(),
                Some(ok),
                "expected valid Host `{ok}`"
            );
        }
        for bad in [
            "",
            "*",
            "*.evil.com",
            "user@evil.com",
            "evil.com?x=1",
            "evil.com#frag",
            "evil.com; script-src *",
            "evil.com/path",
            "evil.com:99999",
            "[]",
        ] {
            assert!(
                extract_safe_host(&make_headers(Some(bad))).is_none(),
                "expected rejected Host `{bad}`"
            );
        }
        assert!(extract_safe_host(&make_headers(None)).is_none());
    }

    #[tokio::test]
    async fn serve_mod_asset_enforces_host_csp_and_propagates_resolver_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let ui_dir = tmp.path().join("ui");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::write(ui_dir.join("index.html"), "<html>ok</html>").unwrap();
        let auth = AuthGate::open(&RidePaths::new(tmp.path())).unwrap();
        let ticket = auth.asset_ticket().to_string();

        // 1. Valid Host -> 200 OK with strict CSP.
        let root_ok = ui_dir.clone();
        let state_ok = HttpState {
            auth: auth.clone(),
            internal_zenoh_ws_url: "ws://127.0.0.1:1".into(),
            read_blob: Arc::new(|_| Ok(None)),
            resolve_assets_root: Arc::new(move |_| Ok(Some(root_ok.clone()))),
        };
        for valid_host in ["127.0.0.1:17433", "ride.example.com", "[::1]:8443"] {
            let resp = serve_mod_asset(
                &state_ok,
                Method::GET,
                &make_headers(Some(valid_host)),
                &ticket,
                "demo-mod",
                "index.html",
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let csp = resp
                .headers()
                .get("Content-Security-Policy")
                .expect("HTML response must include CSP")
                .to_str()
                .unwrap();
            assert!(
                csp.contains(&format!("http://{valid_host}/mods/{ticket}/demo-mod/")),
                "unexpected csp: {csp}"
            );
        }

        // 2. Malicious or missing Host -> 400 Bad Request (fail closed, never 200 without CSP).
        for bad_host in [
            None,
            Some("*"),
            Some("*.evil.com"),
            Some("user@evil.com"),
            Some("evil.com?x"),
            Some("evil.com#x"),
            Some("evil.com; script-src *"),
        ] {
            let resp = serve_mod_asset(
                &state_ok,
                Method::GET,
                &make_headers(bad_host),
                &ticket,
                "demo-mod",
                "index.html",
            )
            .await;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for Host={bad_host:?}"
            );
        }

        // 3. Resolver error -> 500 Internal Server Error (not silently swallowed into 404).
        let state_err = HttpState {
            auth,
            internal_zenoh_ws_url: "ws://127.0.0.1:1".into(),
            read_blob: Arc::new(|_| Ok(None)),
            resolve_assets_root: Arc::new(|_| Err("disk manifest io failure".into())),
        };
        let resp = serve_mod_asset(
            &state_err,
            Method::GET,
            &make_headers(Some("127.0.0.1:17433")),
            &ticket,
            "demo-mod",
            "index.html",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
