//! Peer-side `wasi:http/handler@0.3.0` serving static novel UI assets from
//! `/assets` and bridging `/api/novel/rpc` + `/api/novel/stream` to Central.

use std::future::{Future, poll_fn};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::pin::pin;
use std::task::Poll;

use serde_json::json;
use wit_bindgen::rt::async_support::{StreamResult, spawn_local};

use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::wasi::clocks::monotonic_clock;
use crate::wasi::http::types::{ErrorCode, Fields, Method, Request, Response};
use crate::{wit_future, wit_stream};

const ASSETS_DIR: &str = "/assets";
const MAX_BODY_BYTES: usize = 64 * 1024;
const RPC_TIMEOUT_MS: u64 = 30_000;
const SSE_KEEPALIVE_NS: u64 = 15_000_000_000;

pub(crate) async fn handle_http(request: Request) -> Result<Response, ErrorCode> {
    let method = request.get_method();
    let target = request
        .get_path_with_query()
        .unwrap_or_else(|| "/".to_string());
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target.as_str(), ""),
    };

    match (&method, path) {
        (Method::Post, "/api/novel/rpc") => handle_rpc_proxy(request).await,
        (Method::Get, "/api/novel/stream") => handle_sse_proxy(query).await,
        (Method::Get | Method::Head, asset_path) => serve_asset(
            Path::new(ASSETS_DIR),
            asset_path,
            matches!(method, Method::Head),
        ),
        _ => bytes_response(
            405,
            "text/plain; charset=utf-8",
            None,
            b"method not allowed".to_vec(),
        ),
    }
}

async fn read_body_capped(request: Request) -> Result<Option<Vec<u8>>, ErrorCode> {
    let (done_tx, done_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut stream, trailers_rx) = Request::consume_body(request, done_rx);
    let mut out = Vec::new();
    let mut too_large = false;
    loop {
        let (status, chunk) = stream.read(Vec::with_capacity(4096)).await;
        if !too_large {
            if out.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                too_large = true;
                out.clear();
            } else {
                out.extend_from_slice(&chunk);
            }
        }
        if matches!(status, StreamResult::Dropped) {
            break;
        }
    }
    let _ = done_tx.write(Ok(())).await;
    trailers_rx.await?;
    Ok((!too_large).then_some(out))
}

async fn handle_rpc_proxy(request: Request) -> Result<Response, ErrorCode> {
    let Some(body) = read_body_capped(request).await? else {
        return json_error(413, "request body exceeds 64 KiB limit");
    };
    match bus::request(
        crate::contract::channels::NOVEL_RPC.to_string(),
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
        Ok(bytes) => bytes_response(
            200,
            "application/json; charset=utf-8",
            Some("no-cache"),
            bytes,
        ),
        Err(err) => json_error(400, &err),
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == key && !v.is_empty() {
            return Some(percent_decode(v));
        }
    }
    None
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + b - b'a'),
        b'A'..=b'F' => Some(10 + b - b'A'),
        _ => None,
    }
}

async fn next_sse_frame<F: Future>(
    mut done: std::pin::Pin<&mut F>,
    sub: &mut wit_bindgen::rt::async_support::StreamReader<Result<Vec<u8>, String>>,
) -> Option<Vec<u8>> {
    let mut next_fut = pin!(sub.next());
    let mut keepalive_fut = pin!(monotonic_clock::wait_for(SSE_KEEPALIVE_NS));
    poll_fn(|cx| {
        if done.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        if let Poll::Ready(item) = next_fut.as_mut().poll(cx) {
            return match item {
                Some(Ok(chunk)) => {
                    Poll::Ready(Some([b"data: ", chunk.as_slice(), b"\n\n"].concat()))
                }
                _ => Poll::Ready(None),
            };
        }
        if keepalive_fut.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(b": keepalive\n\n".to_vec()));
        }
        Poll::Pending
    })
    .await
}

async fn handle_sse_proxy(query: &str) -> Result<Response, ErrorCode> {
    let save_id = query_param(query, "save_id");
    let novel_id = query_param(query, "novel_id");
    let req_bytes = serde_json::to_vec(&json!({
        "save_id": save_id,
        "novel_id": novel_id,
    }))
    .map_err(|e| ErrorCode::InternalError(Some(e.to_string())))?;
    let stream = match bus::request_stream(
        crate::contract::channels::NOVEL_STREAM.to_string(),
        req_bytes,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
    {
        Ok(s) => s,
        Err(err) => return json_error(503, &err),
    };

    let headers = Fields::new();
    for (name, value) in [
        ("content-type", "text/event-stream; charset=utf-8"),
        ("cache-control", "no-cache"),
        ("x-accel-buffering", "no"),
    ] {
        append_header(&headers, name, value)?;
    }
    let (mut body_tx, body_rx) = wit_stream::new();
    let (trailers_tx, trailers_rx) = wit_future::new(|| Ok(None));
    let (resp, done_rx) = Response::new(headers, Some(body_rx), trailers_rx);
    resp.set_status_code(200)
        .map_err(|()| ErrorCode::InternalError(Some("invalid status".into())))?;

    drop(spawn_local(async move {
        let mut sub = stream;
        let mut done_fut = pin!(std::future::IntoFuture::into_future(done_rx));
        while let Some(frame) = next_sse_frame(done_fut.as_mut(), &mut sub).await {
            if !body_tx.write_all(frame).await.is_empty() {
                break;
            }
        }
        drop(sub);
        drop(body_tx);
        let _ = trailers_tx.write(Ok(None)).await;
    }));

    Ok(resp)
}

fn json_error(status: u16, msg: &str) -> Result<Response, ErrorCode> {
    let body = serde_json::to_vec(&json!({ "error": msg }))
        .map_err(|e| ErrorCode::InternalError(Some(e.to_string())))?;
    bytes_response(
        status,
        "application/json; charset=utf-8",
        Some("no-cache"),
        body,
    )
}

fn append_header(headers: &Fields, name: &str, value: &str) -> Result<(), ErrorCode> {
    headers
        .append(name, value.as_bytes())
        .map_err(|err| ErrorCode::InternalError(Some(format!("header `{name}`: {err:?}"))))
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
    if let Some(cc) = cache_control {
        append_header(&headers, "cache-control", cc)?;
    }
    let (mut body_tx, body_rx) = wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (response, _) = Response::new(headers, Some(body_rx), trailers_rx);
    response
        .set_status_code(status)
        .map_err(|()| ErrorCode::InternalError(Some("invalid status code".into())))?;
    drop(spawn_local(async move {
        if !body.is_empty() {
            let _ = body_tx.write_all(body).await;
        }
        drop(body_tx);
        let _ = trailers_tx.write(Ok(None)).await;
    }));
    Ok(response)
}

fn resolve_asset_path(root: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim_start_matches('/');
    let rel = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };
    let mut path = PathBuf::from(root);
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => path.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(path)
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn allows_index_fallback(raw_path: &str) -> bool {
    let rel = raw_path.trim_start_matches('/');
    if rel.starts_with("api/") || rel == "api" || rel.starts_with("assets/") {
        return false;
    }
    !matches!(
        Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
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

fn serve_asset(root: &Path, raw_path: &str, head_only: bool) -> Result<Response, ErrorCode> {
    let Some(candidate) = resolve_asset_path(root, raw_path) else {
        return bytes_response(
            400,
            "text/plain; charset=utf-8",
            None,
            b"invalid path".to_vec(),
        );
    };
    let (resolved, bytes) = match std::fs::read(&candidate) {
        Ok(b) => (candidate, b),
        Err(err) if err.kind() == ErrorKind::NotFound && allows_index_fallback(raw_path) => {
            let fallback = root.join("index.html");
            match std::fs::read(&fallback) {
                Ok(b) => (fallback, b),
                Err(_) => {
                    return bytes_response(
                        404,
                        "text/plain; charset=utf-8",
                        None,
                        b"not found".to_vec(),
                    );
                }
            }
        }
        Err(_) => {
            return bytes_response(
                404,
                "text/plain; charset=utf-8",
                None,
                b"not found".to_vec(),
            );
        }
    };
    let ctype = content_type_for(&resolved);
    let cache = if raw_path.starts_with("/assets/") {
        Some("public, max-age=31536000, immutable")
    } else {
        Some("no-cache")
    };
    let body = if head_only { Vec::new() } else { bytes };
    bytes_response(200, ctype, cache, body)
}

#[cfg(test)]
mod tests {
    use super::allows_index_fallback;

    #[test]
    fn spa_fallback_allows_dotted_params_and_blocks_static_paths() {
        assert!(allows_index_fallback("/novels/ch.1/play/save.2"));
        assert!(allows_index_fallback("/novels/my-story"));
        assert!(!allows_index_fallback("/assets/missing.js"));
        assert!(!allows_index_fallback("/api/novel/rpc"));
        assert!(!allows_index_fallback("/icon.png"));
        assert!(!allows_index_fallback("/bundle.css"));
    }
}
