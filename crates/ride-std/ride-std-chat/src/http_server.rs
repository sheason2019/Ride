//! WASIp3 `wasi:http/handler@0.3.0` server for `ride-std-chat`'s isolated subdomain origin.
//!
//! Serves the Chat/Config SPA static assets from the read-only `/assets` preopen alongside
//! same-origin HTTP/SSE endpoints backed by the Peer bus (and Central for config RPC):
//! - `POST /api/peer/rpc`   -> `ghcr.io/sheason2019/ride-std-peer#rpc` (Local Peer)
//! - `GET  /api/peer/stream` -> SSE stream from `ghcr.io/sheason2019/ride-std-peer#stream` (Local Peer)
//! - `POST /api/config/rpc`   -> `ghcr.io/sheason2019/ride-std-chat#config` (Central)
//! - `GET  /api/miniapps`     -> gather `ghcr.io/sheason2019/ride-std-chat#ext/miniapps` (All)
//! - `GET  /api/media/{scope}/{path...}` -> `ghcr.io/sheason2019/ride-std-peer#media` (Local Peer)
//! - `GET|HEAD /*`            -> static files under `/assets` (`/` -> `/index.html`)

use std::future::{Future, poll_fn};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::pin::pin;
use std::task::Poll;

use serde_json::json;
use wit_bindgen::rt::async_support::{StreamResult, spawn_local};

use crate::exports::wasi::http::handler::Guest as HttpHandler;
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::wasi::clocks::monotonic_clock;
use crate::wasi::http::types::{ErrorCode, Fields, Method, Request, Response};
use crate::{ChatComponent, config_schema, miniapps, wit_future, wit_stream};

const PEER_STREAM_CHANNEL: &str = crate::contract::channels::PEER_SESSION_STREAM;
const PEER_MEDIA_CHANNEL: &str = crate::contract::channels::PEER_MEDIA_READ;

pub(crate) fn peer_rpc_channel(body: &[u8]) -> Result<&'static str, String> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|err| format!("invalid peer rpc JSON: {err}"))?;
    let op = value
        .as_object()
        .and_then(|obj| obj.get("op"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "peer rpc payload must be a JSON object with string \"op\"".to_string())?;
    Ok(match op {
        "snapshot" | "selected" | "row_count" | "prompt_at" | "live_state" | "resolve_slash"
        | "get_agent" | "media_size" | "media_ok" => crate::contract::channels::PEER_SESSION_READ,
        _ => crate::contract::channels::PEER_SESSION_CONTROL,
    })
}
const ASSETS_ROOT: &str = "/assets";
const RPC_TIMEOUT_MS: u64 = 60_000;
const SSE_KEEPALIVE_NS: u64 = 15_000_000_000;

impl HttpHandler for ChatComponent {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        let method = request.get_method();
        let raw_target = request
            .get_path_with_query()
            .unwrap_or_else(|| "/".to_string());
        let path = raw_target.split('?').next().unwrap_or("/");

        match (&method, path) {
            (Method::Post, "/api/peer/rpc") => handle_peer_rpc(request).await,
            (Method::Get, "/api/peer/stream") => handle_peer_stream().await,
            (Method::Post, "/api/config/rpc") => handle_config_rpc(request).await,
            (Method::Get, "/api/miniapps") => handle_miniapps().await,
            (Method::Get | Method::Head, p) if p.starts_with("/api/media/") => {
                handle_media(p, matches!(method, Method::Head)).await
            }
            (Method::Get | Method::Head, p) => {
                serve_static_asset(Path::new(ASSETS_ROOT), p, matches!(method, Method::Head))
            }
            _ => text_response(405, "method not allowed"),
        }
    }
}

const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;

async fn read_request_body(req: Request) -> Result<Option<Vec<u8>>, ErrorCode> {
    let (done_tx, done_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut stream, trailers_rx) = Request::consume_body(req, done_rx);
    let mut out = Vec::new();
    let mut too_large = false;
    loop {
        let (result, chunk) = stream.read(Vec::with_capacity(8192)).await;
        if !too_large {
            if out.len().saturating_add(chunk.len()) > MAX_REQUEST_BODY_BYTES {
                too_large = true;
                out.clear();
            } else {
                out.extend_from_slice(&chunk);
            }
        }
        if matches!(result, StreamResult::Dropped) {
            break;
        }
    }
    let _ = done_tx.write(Ok(())).await;
    trailers_rx.await?;
    Ok((!too_large).then_some(out))
}

async fn handle_peer_rpc(request: Request) -> Result<Response, ErrorCode> {
    let Some(body) = read_request_body(request).await? else {
        return json_error_response(413, "request body exceeds 16 MiB limit");
    };
    let channel = match peer_rpc_channel(&body) {
        Ok(channel) => channel,
        Err(err) => return json_error_response(400, &err),
    };
    match bus::request(
        channel.to_string(),
        body,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: Some(RPC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await
    {
        Ok(bytes) => bytes_response(200, "application/json; charset=utf-8", None, bytes),
        Err(err) => json_error_response(500, &err),
    }
}

async fn handle_config_rpc(request: Request) -> Result<Response, ErrorCode> {
    let Some(body) = read_request_body(request).await? else {
        return json_error_response(413, "request body exceeds 16 MiB limit");
    };
    match bus::request(
        config_schema::CHAT_CONFIG_CHANNEL.to_string(),
        body,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(RPC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await
    {
        Ok(bytes) => bytes_response(200, "application/json; charset=utf-8", None, bytes),
        Err(err) => json_error_response(500, &err),
    }
}

async fn handle_miniapps() -> Result<Response, ErrorCode> {
    match miniapps::gather_miniapps().await {
        Ok(list) => {
            let body = serde_json::to_vec(&json!({ "miniapps": list }))
                .map_err(|err| ErrorCode::InternalError(Some(err.to_string())))?;
            bytes_response(
                200,
                "application/json; charset=utf-8",
                Some("no-cache"),
                body,
            )
        }
        Err(err) => json_error_response(500, &err),
    }
}

enum SseTick {
    Closed,
    Keepalive,
    Bus(Option<Result<Vec<u8>, String>>),
}

async fn handle_peer_stream() -> Result<Response, ErrorCode> {
    let stream = match bus::request_stream(
        PEER_STREAM_CHANNEL.to_string(),
        Vec::new(),
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
    {
        Ok(stream) => stream,
        Err(err) => return json_error_response(503, &err),
    };

    let headers = Fields::new();
    append_header(&headers, "content-type", "text/event-stream; charset=utf-8")?;
    append_header(&headers, "cache-control", "no-cache")?;
    append_header(&headers, "x-accel-buffering", "no")?;

    let (mut body_tx, body_rx) = wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (resp, done_rx) = Response::new(headers, Some(body_rx), trailers_rx);
    resp.set_status_code(200)
        .map_err(|()| ErrorCode::InternalError(Some("invalid status".into())))?;

    drop(spawn_local(async move {
        let mut sub = stream;
        let mut done_fut = pin!(std::future::IntoFuture::into_future(done_rx));
        loop {
            let tick = {
                let mut next_fut = pin!(sub.next());
                let mut keepalive_fut = pin!(monotonic_clock::wait_for(SSE_KEEPALIVE_NS));
                poll_fn(|cx| {
                    if done_fut.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(SseTick::Closed);
                    }
                    if let Poll::Ready(item) = next_fut.as_mut().poll(cx) {
                        return Poll::Ready(SseTick::Bus(item));
                    }
                    if keepalive_fut.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(SseTick::Keepalive);
                    }
                    Poll::Pending
                })
                .await
            };
            match tick {
                SseTick::Closed | SseTick::Bus(Some(Err(_)) | None) => break,
                SseTick::Keepalive => {
                    if !body_tx
                        .write_all(b": keepalive\n\n".to_vec())
                        .await
                        .is_empty()
                    {
                        break;
                    }
                }
                SseTick::Bus(Some(Ok(chunk))) => {
                    let frame = format_sse_frame(&chunk);
                    if !body_tx.write_all(frame).await.is_empty() {
                        break;
                    }
                }
            }
        }
        drop(sub);
        drop(body_tx);
        let _ = trailers_tx.write(Ok(None)).await;
    }));

    Ok(resp)
}

async fn handle_media(path: &str, head_only: bool) -> Result<Response, ErrorCode> {
    let Some((scope, rel)) = parse_media_route(path) else {
        return text_response(400, "invalid media path");
    };
    let req_bytes = serde_json::to_vec(&json!({ "scope": scope, "path": rel }))
        .map_err(|err| ErrorCode::InternalError(Some(err.to_string())))?;
    match bus::request(
        PEER_MEDIA_CHANNEL.to_string(),
        req_bytes,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: Some(RPC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await
    {
        Ok(bytes) => {
            let mime = detect_mime(Path::new(&rel), &bytes);
            let out = if head_only { Vec::new() } else { bytes };
            bytes_response(200, mime, Some("public, max-age=31536000, immutable"), out)
        }
        Err(err) => {
            let status = if err.contains("not_found") || err.contains("No such file") {
                404
            } else {
                500
            };
            text_response(status, &err)
        }
    }
}

fn is_spa_fallback_path(rel_path: &str) -> bool {
    if rel_path.starts_with("api/") || rel_path == "api" || rel_path.starts_with("assets/") {
        return false;
    }
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    !matches!(
        ext.as_deref(),
        Some(
            "html"
                | "htm"
                | "js"
                | "mjs"
                | "css"
                | "map"
                | "json"
                | "wasm"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "svg"
                | "ico"
                | "woff"
                | "woff2"
                | "txt"
        )
    )
}

fn serve_static_asset(root: &Path, raw_path: &str, head_only: bool) -> Result<Response, ErrorCode> {
    let rel_raw = raw_path.trim_start_matches('/');
    let rel_raw = if rel_raw.is_empty() {
        "index.html"
    } else {
        rel_raw
    };
    let Ok(decoded) = percent_decode(rel_raw) else {
        return text_response(400, "invalid percent-encoding");
    };
    let Some(file_path) = resolve_asset_path(root, &decoded) else {
        return text_response(403, "forbidden");
    };
    let (served_path, bytes, is_spa) = match std::fs::read(&file_path) {
        Ok(bytes) => (file_path, bytes, false),
        Err(err) if err.kind() == ErrorKind::NotFound && is_spa_fallback_path(&decoded) => {
            let fallback = root.join("index.html");
            match std::fs::read(&fallback) {
                Ok(bytes) => (fallback, bytes, true),
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    return text_response(404, "not found");
                }
                Err(err) => return text_response(500, &format!("failed to read asset: {err}")),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return text_response(404, "not found"),
        Err(err) => return text_response(500, &format!("failed to read asset: {err}")),
    };
    let mime = detect_mime(&served_path, &bytes);
    let cache = if is_spa || decoded.ends_with(".html") || decoded.ends_with(".htm") {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    let body = if head_only { Vec::new() } else { bytes };
    bytes_response(200, mime, Some(cache), body)
}

fn parse_media_route(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("/api/media/")?;
    let (raw_scope, raw_rel) = rest.split_once('/')?;
    let scope = percent_decode(raw_scope).ok()?;
    let rel = percent_decode(raw_rel).ok()?;
    if scope.is_empty()
        || scope.contains('/')
        || scope.contains('\\')
        || scope.contains('\0')
        || scope == "."
        || scope == ".."
    {
        return None;
    }
    let clean_rel = rel.trim_start_matches('/');
    if clean_rel.is_empty() || !is_confined_relative(clean_rel) {
        return None;
    }
    Some((scope, clean_rel.to_string()))
}

fn is_confined_relative(rel: &str) -> bool {
    if rel.contains('\0') || rel.contains('\\') {
        return false;
    }
    let mut has_normal = false;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
}

fn resolve_asset_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if !is_confined_relative(rel) {
        return None;
    }
    let mut joined = root.to_path_buf();
    for comp in Path::new(rel).components() {
        if let Component::Normal(seg) = comp {
            joined.push(seg);
        }
    }
    Some(joined)
}

fn percent_decode(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or(())?;
            let lo = hex_nibble(bytes[i + 2]).ok_or(())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn format_sse_frame(chunk: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(chunk);
    let mut frame = Vec::with_capacity(chunk.len() + 16);
    for line in text.split('\n') {
        frame.extend_from_slice(b"data: ");
        frame.extend_from_slice(line.trim_end_matches('\r').as_bytes());
        frame.push(b'\n');
    }
    frame.push(b'\n');
    frame
}

fn detect_mime(path: &Path, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn append_header(headers: &Fields, name: &str, value: &str) -> Result<(), ErrorCode> {
    headers
        .append(name, value.as_bytes())
        .map_err(|_| ErrorCode::InternalError(Some(format!("invalid header `{name}`"))))
}

fn text_response(status: u16, msg: &str) -> Result<Response, ErrorCode> {
    bytes_response(
        status,
        "text/plain; charset=utf-8",
        None,
        msg.as_bytes().to_vec(),
    )
}

fn json_error_response(status: u16, msg: &str) -> Result<Response, ErrorCode> {
    let body = serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default();
    bytes_response(status, "application/json; charset=utf-8", None, body)
}

fn bytes_response(
    status: u16,
    content_type: &str,
    cache_control: Option<&str>,
    body: Vec<u8>,
) -> Result<Response, ErrorCode> {
    let headers = Fields::new();
    append_header(&headers, "content-type", content_type)?;
    append_header(&headers, "content-length", &body.len().to_string())?;
    append_header(&headers, "x-content-type-options", "nosniff")?;
    if let Some(cache) = cache_control {
        append_header(&headers, "cache-control", cache)?;
    }
    let (mut body_tx, body_rx) = wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (resp, _done) = Response::new(headers, Some(body_rx), trailers_rx);
    resp.set_status_code(status)
        .map_err(|()| ErrorCode::InternalError(Some("invalid status".into())))?;
    drop(spawn_local(async move {
        if !body.is_empty() {
            let _ = body_tx.write_all(body).await;
        }
        drop(body_tx);
        let _ = trailers_tx.write(Ok(None)).await;
    }));
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_media_route_validates_scope_and_rejects_traversal() {
        assert_eq!(
            parse_media_route("/api/media/agent-1/images/shot%201.png"),
            Some(("agent-1".into(), "images/shot 1.png".into()))
        );
        assert_eq!(parse_media_route("/api/media/../images/a.png"), None);
        assert_eq!(
            parse_media_route("/api/media/agent-1/../../etc/passwd"),
            None
        );
        assert_eq!(parse_media_route("/api/media/agent-1/%2e%2e/secret"), None);
        assert_eq!(parse_media_route("/api/media/agent-1/"), None);
        assert_eq!(parse_media_route("/api/media/"), None);
    }

    #[test]
    fn resolve_asset_path_confines_to_assets_root() {
        let root = Path::new("/assets");
        assert_eq!(
            resolve_asset_path(root, "assets/index.js"),
            Some(PathBuf::from("/assets/assets/index.js"))
        );
        assert_eq!(resolve_asset_path(root, "../secret.txt"), None);
        assert_eq!(resolve_asset_path(root, "/etc/passwd"), None);
    }

    #[test]
    fn format_sse_frame_prefixes_each_line() {
        assert_eq!(
            String::from_utf8(format_sse_frame(br#"{"type":"agents"}"#)).unwrap(),
            "data: {\"type\":\"agents\"}\n\n"
        );
    }

    #[test]
    fn spa_fallback_allows_routes_and_excludes_assets_and_api() {
        assert!(is_spa_fallback_path("miniapps"));
        assert!(is_spa_fallback_path("agents/gpt-4.1"));
        assert!(is_spa_fallback_path("settings"));
        assert!(!is_spa_fallback_path("assets/missing.js"));
        assert!(!is_spa_fallback_path("api/peer/rpc"));
        assert!(!is_spa_fallback_path("app.css"));
    }
}
