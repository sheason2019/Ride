//! Minimal WASIp3 component fixture implementing both `ride:kernel/module-guest@0.1.2`
//! and `wasi:http/handler@0.3.0` to verify arbitrary-path subdomain capture,
//! request/response body streaming, and shared module state in a single actor store.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "http-echo",
        generate_all,
    });
}

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use bindings::exports::ride::kernel::module_guest::Guest as ModuleGuest;
use bindings::exports::wasi::http::handler::Guest as HttpHandler;
use bindings::ride::kernel::bus::ModuleContext;
use bindings::wasi::http::types::{ErrorCode, Fields, Method, Request, Response};
use wit_bindgen::rt::async_support::{StreamResult, spawn_local};

static STARTED: AtomicUsize = AtomicUsize::new(0);
static REQUEST_COUNT: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_SSE: AtomicUsize = AtomicUsize::new(0);

struct Component;

impl ModuleGuest for Component {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if std::path::Path::new("/assets/central-only").is_file()
            && ctx.node_info().role != bindings::ride::kernel::sys::NodeRole::Central
        {
            return Ok(());
        }
        STARTED.fetch_add(1, Ordering::AcqRel);
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

fn format_method(method: &Method) -> String {
    match method {
        Method::Get => "GET".into(),
        Method::Head => "HEAD".into(),
        Method::Post => "POST".into(),
        Method::Put => "PUT".into(),
        Method::Delete => "DELETE".into(),
        Method::Connect => "CONNECT".into(),
        Method::Options => "OPTIONS".into(),
        Method::Trace => "TRACE".into(),
        Method::Patch => "PATCH".into(),
        Method::Other(other) => other.clone(),
    }
}

async fn read_body(req: Request) -> Vec<u8> {
    let (done_tx, done_rx) = bindings::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut stream, trailers_rx) = Request::consume_body(req, done_rx);
    let mut out = Vec::new();
    loop {
        let (result, chunk) = stream.read(Vec::with_capacity(4096)).await;
        out.extend_from_slice(&chunk);
        if matches!(result, StreamResult::Dropped) {
            break;
        }
    }
    let _ = done_tx.write(Ok(())).await;
    let _ = trailers_rx.await;
    out
}

fn ok_response(status: u16, content_type: &str, body: Vec<u8>) -> Result<Response, ErrorCode> {
    let headers = Fields::new();
    headers
        .append("content-type", content_type.as_bytes())
        .map_err(|_| ErrorCode::InternalError(Some("invalid content-type".into())))?;
    headers
        .append("content-length", body.len().to_string().as_bytes())
        .map_err(|_| ErrorCode::InternalError(Some("invalid content-length".into())))?;
    headers
        .append("x-echo-handler", b"wasip3")
        .map_err(|_| ErrorCode::InternalError(Some("invalid header".into())))?;
    let (mut body_tx, body_rx) = bindings::wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) =
        bindings::wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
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

impl HttpHandler for Component {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        let seq = REQUEST_COUNT.fetch_add(1, Ordering::AcqRel) + 1;
        let method = format_method(&request.get_method());
        let path_with_query = request
            .get_path_with_query()
            .unwrap_or_else(|| "/".to_string());
        let authority = request.get_authority().unwrap_or_default();
        let custom_header = request
            .get_headers()
            .get("x-client-token")
            .into_iter()
            .next()
            .and_then(|v| String::from_utf8(v).ok())
            .unwrap_or_default();

        if path_with_query == "/slow" {
            bindings::wasi::clocks::monotonic_clock::wait_for(150_000_000).await;
            return ok_response(200, "text/plain; charset=utf-8", b"slow-done".to_vec());
        }

        if path_with_query == "/sse-active" {
            return ok_response(
                200,
                "text/plain; charset=utf-8",
                ACTIVE_SSE.load(Ordering::Acquire).to_string().into_bytes(),
            );
        }

        if path_with_query == "/asset-text" {
            let content = std::fs::read("/assets/index.txt").unwrap_or_else(|_| b"missing".to_vec());
            return ok_response(200, "text/plain; charset=utf-8", content);
        }

        if path_with_query == "/sse-infinite" {
            let headers = Fields::new();
            let _ = headers.append("content-type", b"text/event-stream");
            let (mut body_tx, body_rx) = bindings::wit_stream::new::<u8>();
            let (trailers_tx, trailers_rx) =
                bindings::wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
            let (resp, done_rx) = Response::new(headers, Some(body_rx), trailers_rx);
            ACTIVE_SSE.fetch_add(1, Ordering::AcqRel);
            drop(spawn_local(async move {
                let mut done_fut = pin!(std::future::IntoFuture::into_future(done_rx));
                if body_tx.write_all(b"data: open\n\n".to_vec()).await.is_empty() {
                    loop {
                        let mut tick =
                            pin!(bindings::wasi::clocks::monotonic_clock::wait_for(100_000_000));
                        let closed = poll_fn(|cx| {
                            if done_fut.as_mut().poll(cx).is_ready() {
                                return Poll::Ready(true);
                            }
                            if tick.as_mut().poll(cx).is_ready() {
                                return Poll::Ready(false);
                            }
                            Poll::Pending
                        })
                        .await;
                        if closed
                            || !body_tx
                                .write_all(b": keepalive\n\n".to_vec())
                                .await
                                .is_empty()
                        {
                            break;
                        }
                    }
                }
                ACTIVE_SSE.fetch_sub(1, Ordering::AcqRel);
                drop(body_tx);
                let _ = trailers_tx.write(Ok(None)).await;
            }));
            return Ok(resp);
        }

        if path_with_query == "/stream" {
            let headers = Fields::new();
            let _ = headers.append("content-type", b"text/event-stream");
            let (mut body_tx, body_rx) = bindings::wit_stream::new::<u8>();
            let (trailers_tx, trailers_rx) =
                bindings::wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
            let (resp, _done) = Response::new(headers, Some(body_rx), trailers_rx);
            drop(spawn_local(async move {
                let _ = body_tx.write_all(b"data: chunk-1\n\n".to_vec()).await;
                let _ = body_tx.write_all(b"data: chunk-2\n\n".to_vec()).await;
                drop(body_tx);
                let _ = trailers_tx.write(Ok(None)).await;
            }));
            return Ok(resp);
        }

        let body_bytes = read_body(request).await;
        let body_text = String::from_utf8_lossy(&body_bytes);
        let started = STARTED.load(Ordering::Acquire);
        let payload = format!(
            "method={method}\npath={path_with_query}\nauthority={authority}\ntoken={custom_header}\nstarted={started}\nseq={seq}\nbody={body_text}"
        );
        let status = if method == "POST" { 201 } else { 200 };
        ok_response(status, "text/plain; charset=utf-8", payload.into_bytes())
    }
}

bindings::export!(Component with_types_in bindings);
