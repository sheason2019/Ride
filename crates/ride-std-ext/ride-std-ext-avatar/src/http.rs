//! `wasi:http/handler@0.3.0` serving static `/assets` (UI + `.vrm`/`.vrma` MIME types)
//! and proxying `/api/avatar/rpc` + `/api/avatar/stream` to Central over Zenoh.

use std::future::{Future, poll_fn};
use std::path::{Component, Path, PathBuf};
use std::pin::pin;
use std::task::Poll;

use serde_json::json;
use wit_bindgen::rt::async_support::{StreamResult, spawn_local};

use crate::contract::channels;
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::wasi::clocks::monotonic_clock;
use crate::wasi::http::types::{ErrorCode, Fields, Method, Request, Response};
use crate::{wit_future, wit_stream};

const ASSET_ROOT: &str = "/assets";
const RPC_LIMIT_BYTES: usize = 128 * 1024;
const PING_INTERVAL_NS: u64 = 15_000_000_000;

pub async fn dispatch(req: Request) -> Result<Response, ErrorCode> {
    let method = req.get_method();
    let full = req.get_path_with_query().unwrap_or_else(|| "/".into());
    let route = full.split('?').next().unwrap_or("/");

    match (&method, route) {
        (Method::Post, "/api/avatar/rpc") => proxy_rpc(req).await,
        (Method::Get, "/api/avatar/stream") => proxy_sse().await,
        (Method::Get | Method::Head, path) => static_file(path, matches!(method, Method::Head)),
        _ => send_bytes(
            405,
            "text/plain; charset=utf-8",
            None,
            b"method not allowed".to_vec(),
        ),
    }
}

async fn collect_body(req: Request) -> Result<Option<Vec<u8>>, ErrorCode> {
    let (fin_tx, fin_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut reader, trailers) = Request::consume_body(req, fin_rx);
    let mut buf = Vec::new();
    let mut overflow = false;
    loop {
        let (state, part) = reader.read(Vec::with_capacity(4096)).await;
        if !overflow {
            if buf.len().saturating_add(part.len()) > RPC_LIMIT_BYTES {
                overflow = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&part);
            }
        }
        if matches!(state, StreamResult::Dropped) {
            break;
        }
    }
    let _ = fin_tx.write(Ok(())).await;
    trailers.await?;
    Ok((!overflow).then_some(buf))
}

async fn proxy_rpc(req: Request) -> Result<Response, ErrorCode> {
    let Some(body) = collect_body(req).await? else {
        return send_json(413, &json!({ "error": "payload exceeds 128 KiB limit" }));
    };
    let opts = RequestOptions {
        node: RequestNode::Central,
        allow_draining: false,
        target: None,
        timeout_ms: Some(15_000),
        trace_id: None,
    };
    match bus::request(channels::AVATAR_RPC.into(), body, opts).await {
        Ok(reply) => send_bytes(
            200,
            "application/json; charset=utf-8",
            Some("no-cache"),
            reply,
        ),
        Err(err) => send_json(400, &json!({ "error": err })),
    }
}

async fn poll_event_or_ping<F: Future>(
    mut closed: std::pin::Pin<&mut F>,
    stream: &mut wit_bindgen::rt::async_support::StreamReader<Result<Vec<u8>, String>>,
) -> Option<Vec<u8>> {
    let mut recv = pin!(stream.next());
    let mut timer = pin!(monotonic_clock::wait_for(PING_INTERVAL_NS));
    poll_fn(|cx| {
        if closed.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        if let Poll::Ready(entry) = recv.as_mut().poll(cx) {
            return match entry {
                Some(Ok(payload)) => {
                    let mut frame = Vec::with_capacity(payload.len() + 8);
                    frame.extend_from_slice(b"data: ");
                    frame.extend_from_slice(&payload);
                    frame.extend_from_slice(b"\n\n");
                    Poll::Ready(Some(frame))
                }
                _ => Poll::Ready(None),
            };
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(b": ping\n\n".to_vec()));
        }
        Poll::Pending
    })
    .await
}

async fn proxy_sse() -> Result<Response, ErrorCode> {
    let opts = RequestOptions {
        node: RequestNode::Central,
        allow_draining: false,
        target: None,
        timeout_ms: None,
        trace_id: None,
    };
    let mut stream =
        match bus::request_stream(channels::AVATAR_STREAM.into(), b"{}".to_vec(), opts).await {
            Ok(s) => s,
            Err(err) => return send_json(503, &json!({ "error": err })),
        };

    let headers = Fields::new();
    for (k, v) in [
        ("content-type", "text/event-stream; charset=utf-8"),
        ("cache-control", "no-cache"),
        ("x-accel-buffering", "no"),
    ] {
        put_header(&headers, k, v)?;
    }
    let (mut tx, rx) = wit_stream::new();
    let (tr_tx, tr_rx) = wit_future::new(|| Ok(None));
    let (resp, done) = Response::new(headers, Some(rx), tr_rx);
    resp.set_status_code(200)
        .map_err(|()| ErrorCode::InternalError(Some("status error".into())))?;

    drop(spawn_local(async move {
        let mut closed = pin!(std::future::IntoFuture::into_future(done));
        while let Some(chunk) = poll_event_or_ping(closed.as_mut(), &mut stream).await {
            if !tx.write_all(chunk).await.is_empty() {
                break;
            }
        }
        drop(stream);
        drop(tx);
        let _ = tr_tx.write(Ok(None)).await;
    }));
    Ok(resp)
}

fn put_header(headers: &Fields, name: &str, val: &str) -> Result<(), ErrorCode> {
    headers
        .append(name, val.as_bytes())
        .map_err(|e| ErrorCode::InternalError(Some(format!("header `{name}`: {e:?}"))))
}

fn send_json(status: u16, val: &serde_json::Value) -> Result<Response, ErrorCode> {
    let bytes =
        serde_json::to_vec(val).map_err(|e| ErrorCode::InternalError(Some(e.to_string())))?;
    send_bytes(
        status,
        "application/json; charset=utf-8",
        Some("no-cache"),
        bytes,
    )
}

fn send_bytes(
    status: u16,
    mime: &str,
    cache: Option<&str>,
    body: Vec<u8>,
) -> Result<Response, ErrorCode> {
    let headers = Fields::new();
    put_header(&headers, "content-type", mime)?;
    put_header(&headers, "content-length", &body.len().to_string())?;
    if let Some(c) = cache {
        put_header(&headers, "cache-control", c)?;
    }
    let (mut tx, rx) = wit_stream::new::<u8>();
    let (tr_tx, tr_rx) = wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (resp, _) = Response::new(headers, Some(rx), tr_rx);
    resp.set_status_code(status)
        .map_err(|()| ErrorCode::InternalError(Some("status error".into())))?;
    drop(spawn_local(async move {
        if !body.is_empty() {
            let _ = tx.write_all(body).await;
        }
        drop(tx);
        let _ = tr_tx.write(Ok(None)).await;
    }));
    Ok(resp)
}

fn safe_asset_path(raw: &str) -> Option<PathBuf> {
    let clean = raw.trim_start_matches('/');
    let rel = if clean.is_empty() {
        "index.html"
    } else {
        clean
    };
    let mut out = PathBuf::from(ASSET_ROOT);
    for seg in Path::new(rel).components() {
        match seg {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "vrm" | "vrma" | "glb" => "model/gltf-binary",
        _ => "application/octet-stream",
    }
}

fn static_file(raw_path: &str, head: bool) -> Result<Response, ErrorCode> {
    let Some(target) = safe_asset_path(raw_path) else {
        return send_bytes(
            400,
            "text/plain; charset=utf-8",
            None,
            b"invalid path".to_vec(),
        );
    };
    let (resolved, bytes) = match std::fs::read(&target) {
        Ok(b) => (target, b),
        Err(_) if !raw_path.contains('.') => {
            let fallback = Path::new(ASSET_ROOT).join("index.html");
            match std::fs::read(&fallback) {
                Ok(b) => (fallback, b),
                Err(_) => {
                    return send_bytes(
                        404,
                        "text/plain; charset=utf-8",
                        None,
                        b"not found".to_vec(),
                    );
                }
            }
        }
        Err(_) => {
            return send_bytes(
                404,
                "text/plain; charset=utf-8",
                None,
                b"not found".to_vec(),
            );
        }
    };
    let cache = if raw_path.starts_with("/assets/") {
        Some("public, max-age=31536000, immutable")
    } else {
        Some("no-cache")
    };
    send_bytes(
        200,
        mime_for(&resolved),
        cache,
        if head { Vec::new() } else { bytes },
    )
}
