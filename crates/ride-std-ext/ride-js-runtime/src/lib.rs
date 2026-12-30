//! Universal QuickJS (`rquickjs`) WASIp3 guest runtime exposing all Ride
//! guest capabilities to ES modules under `/assets/main.js`.

mod bridge_bus;
mod bridge_io;
mod bridge_tui;
mod handles;

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx, Function, Module, Promise,
    Result as JsResult,
};
use serde_json::json;
use wit_bindgen::rt::async_support::{StreamResult, spawn_local};

wit_bindgen::generate!({
    path: "wit",
    world: "ride:js-runtime/js-runtime-guest@0.1.0",
    generate_all,
});

use exports::ride::kernel::module_guest::Guest as ModuleGuest;
use exports::wasi::http::handler::Guest as HttpHandler;
use ride::kernel::bus::ModuleContext;
use wasi::http::types::{ErrorCode, Fields, Method, Request, Response};

const PRELUDE_JS: &str = include_str!("prelude.js");
const ENTRY_MODULE: &str = "/assets/main.js";
const MAX_REQ_BODY_BYTES: usize = 16 * 1024 * 1024;

type JsHttpOutcome = Result<Option<(String, Vec<u8>)>, String>;

struct HttpReplySlot {
    done: bool,
    result: Option<JsHttpOutcome>,
    waker: Option<Waker>,
}

struct HttpJob {
    meta_json: String,
    body: Vec<u8>,
    reply: Arc<Mutex<HttpReplySlot>>,
}

struct HttpQueue {
    open: bool,
    jobs: VecDeque<HttpJob>,
    worker_waker: Option<Waker>,
}

static HTTP_QUEUE: Mutex<HttpQueue> = Mutex::new(HttpQueue {
    open: false,
    jobs: VecDeque::new(),
    worker_waker: None,
});

// rquickjs's `Schedular` stores a single `AtomicWaker` (`should_poll.waker()`).
// Any ephemeral `async_with` call (such as an HTTP request) overwrites it with
// that short-lived task's waker, which dies once the HTTP call returns. Always
// wake the persistent `driver` loop after `async_with` drops so it re-claims
// the scheduler waker for background `for await` subscriptions (e.g. gathers).
static DRIVER_WAKER: Mutex<Option<Waker>> = Mutex::new(None);

fn register_driver_waker(waker: &Waker) {
    let mut slot = DRIVER_WAKER.lock().unwrap_or_else(|e| e.into_inner());
    if !slot.as_ref().is_some_and(|prev| prev.will_wake(waker)) {
        *slot = Some(waker.clone());
    }
}

fn wake_driver() {
    let waker = DRIVER_WAKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(w) = waker {
        w.wake();
    }
}

struct WakeDriverGuard;

impl Drop for WakeDriverGuard {
    fn drop(&mut self) {
        wake_driver();
    }
}

async fn drive_runtime_loop(rt: AsyncRuntime) {
    let mut drive_fut = Box::pin(rt.drive());
    poll_fn(|cx| {
        register_driver_waker(cx.waker());
        loop {
            match drive_fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) => return Poll::Ready(()),
                Poll::Ready(Err(err)) => {
                    handles::append_runtime_log("error", &format!("unhandled js job error: {err}"));
                }
            }
        }
    })
    .await;
}

struct HttpQueueGuard;

impl Drop for HttpQueueGuard {
    fn drop(&mut self) {
        close_http_queue();
    }
}

fn open_http_queue() -> HttpQueueGuard {
    let mut q = HTTP_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    q.open = true;
    q.jobs.clear();
    q.worker_waker = None;
    HttpQueueGuard
}

fn close_http_queue() {
    handles::set_has_http_handler(false);
    *DRIVER_WAKER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let (worker_waker, jobs) = {
        let mut q = HTTP_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        q.open = false;
        let w = q.worker_waker.take();
        let drained: Vec<HttpJob> = q.jobs.drain(..).collect();
        (w, drained)
    };
    if let Some(w) = worker_waker {
        w.wake();
    }
    for job in jobs {
        finish_http_job(&job.reply, Ok(None));
    }
}

fn finish_http_job(reply: &Arc<Mutex<HttpReplySlot>>, out: JsHttpOutcome) {
    let waker = {
        let mut slot = reply.lock().unwrap_or_else(|e| e.into_inner());
        slot.done = true;
        slot.result = Some(out);
        slot.waker.take()
    };
    if let Some(w) = waker {
        w.wake();
    }
}

async fn next_http_job() -> Option<HttpJob> {
    poll_fn(|cx| {
        let mut q = HTTP_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = q.jobs.pop_front() {
            return Poll::Ready(Some(job));
        }
        if !q.open {
            return Poll::Ready(None);
        }
        q.worker_waker = Some(cx.waker().clone());
        Poll::Pending
    })
    .await
}

async fn dispatch_http_via_worker(meta_json: String, body: Vec<u8>) -> JsHttpOutcome {
    let reply = Arc::new(Mutex::new(HttpReplySlot {
        done: false,
        result: None,
        waker: None,
    }));
    let worker_waker = {
        let mut q = HTTP_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if !q.open {
            return Ok(None);
        }
        q.jobs.push_back(HttpJob {
            meta_json,
            body,
            reply: Arc::clone(&reply),
        });
        q.worker_waker.take()
    };
    if let Some(w) = worker_waker {
        w.wake();
    }
    poll_fn(|cx| {
        let mut slot = reply.lock().unwrap_or_else(|e| e.into_inner());
        if slot.done {
            Poll::Ready(slot.result.take().unwrap_or(Ok(None)))
        } else {
            slot.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await
}

async fn eval_js_http(js_ctx: &AsyncContext, meta_json: String, body: Vec<u8>) -> JsHttpOutcome {
    let _wake_driver = WakeDriverGuard;
    let res = js_ctx
        .async_with(async |c| -> JsHttpOutcome {
            let func: Function<'_> = c
                .globals()
                .get("__ride_dispatch_http")
                .catch(&c)
                .map_err(format_caught)?;
            let prom: Promise<'_> = func
                .call((meta_json, handles::JsBytes(body)))
                .catch(&c)
                .map_err(format_caught)?;
            let val: rquickjs::Value<'_> =
                prom.into_future().await.catch(&c).map_err(format_caught)?;
            if val.is_null() || val.is_undefined() {
                return Ok(None);
            }
            let arr = val
                .into_array()
                .ok_or_else(|| "http handler returned invalid envelope".to_string())?;
            let resp_meta: String = arr.get(0).map_err(|e| e.to_string())?;
            let resp_body: handles::JsBytes = arr.get(1).map_err(|e| e.to_string())?;
            Ok(Some((resp_meta, resp_body.0)))
        })
        .await;
    res.map_err(|e| e.to_string()).and_then(|r| r)
}

fn format_caught(err: CaughtError<'_>) -> String {
    match err {
        CaughtError::Exception(ex) => {
            let msg = ex.message().unwrap_or_else(|| "JS exception".into());
            match ex.stack() {
                Some(stack) if !stack.is_empty() => format!("{msg}\n{stack}"),
                _ => msg,
            }
        }
        CaughtError::Value(val) => format!("JS threw value: {val:?}"),
        CaughtError::Error(e) => e.to_string(),
    }
}

/// WASI-safe ES module resolver & loader rooted directly at a preopened
/// directory (e.g. `/assets`), avoiding `rquickjs::loader::FileResolver`'s
/// `.` relative-path probe which fails when `.` is not preopened.
#[derive(Clone)]
struct AssetsLoader {
    root: PathBuf,
}

impl AssetsLoader {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn resolve_virtual(&self, base: &str, name: &str) -> Option<String> {
        if name.contains('\\') || name.contains('\0') {
            return None;
        }
        let (mut segs, tail) = if let Some(rest) = name.strip_prefix("/assets/") {
            (Vec::new(), rest)
        } else if name.starts_with("./") || name.starts_with("../") {
            let base_rel = base.strip_prefix("/assets/").unwrap_or("main.js");
            let mut base_segs: Vec<String> = base_rel
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let _ = base_segs.pop();
            (base_segs, name)
        } else {
            return None;
        };
        for seg in tail.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    segs.pop()?;
                }
                other => segs.push(other.to_string()),
            }
        }
        if segs.is_empty() {
            return None;
        }
        let disk = segs.iter().fold(self.root.clone(), |p, s| p.join(s));
        let rel = segs.join("/");
        if disk.is_file()
            && matches!(
                disk.extension().and_then(|e| e.to_str()),
                Some("js" | "mjs")
            )
        {
            return Some(format!("/assets/{rel}"));
        }
        if disk.extension().is_none() {
            let dir = segs[..segs.len() - 1]
                .iter()
                .fold(self.root.clone(), |p, s| p.join(s));
            let stem = &segs[segs.len() - 1];
            for ext in ["js", "mjs"] {
                if dir.join(format!("{stem}.{ext}")).is_file() {
                    return Some(format!("/assets/{rel}.{ext}"));
                }
            }
        }
        None
    }

    fn disk_path_for(&self, virtual_path: &str) -> Option<PathBuf> {
        let rest = virtual_path.strip_prefix("/assets/")?;
        if rest.is_empty() || rest.contains('\\') || rest.contains('\0') {
            return None;
        }
        let mut full = self.root.clone();
        for seg in rest.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return None;
            }
            full.push(seg);
        }
        Some(full)
    }
}

impl Resolver for AssetsLoader {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<String> {
        self.resolve_virtual(base, name)
            .ok_or_else(|| rquickjs::Error::new_resolving(base, name))
    }
}

impl Loader for AssetsLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        path: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<Module<'js>> {
        let full = self
            .disk_path_for(path)
            .ok_or_else(|| rquickjs::Error::new_loading(path))?;
        let src = std::fs::read(&full)?;
        Module::declare(ctx.clone(), path, src)
    }
}

struct SlabResetGuard;

impl Drop for SlabResetGuard {
    fn drop(&mut self) {
        handles::reset_slab();
    }
}

pub struct JsRuntimeComponent;

impl ModuleGuest for JsRuntimeComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let rt = AsyncRuntime::new().map_err(|e| format!("quickjs runtime init: {e}"))?;
        let loader = AssetsLoader::new(Path::new("/assets"));
        rt.set_loader(loader.clone(), loader).await;
        let js_ctx = AsyncContext::full(&rt)
            .await
            .map_err(|e| format!("quickjs context init: {e}"))?;

        let drive_rt = rt.clone();
        let driver = spawn_local(drive_runtime_loop(drive_rt));

        handles::set_module_context(ctx);
        let _slab_guard = SlabResetGuard;
        let _http_guard = open_http_queue();
        let http_js_ctx = js_ctx.clone();
        let http_worker = spawn_local(async move {
            while let Some(job) = next_http_job().await {
                let ctx_clone = http_js_ctx.clone();
                spawn_local(async move {
                    let out = eval_js_http(&ctx_clone, job.meta_json, job.body).await;
                    finish_http_job(&job.reply, out);
                });
            }
        });

        let main_src = std::fs::read(ENTRY_MODULE).map_err(|e| {
            let msg = format!("failed to read `{ENTRY_MODULE}`: {e}");
            handles::append_runtime_log("error", &msg);
            msg
        })?;

        let boot_res: Result<bool, String> = {
            let _wake_driver = WakeDriverGuard;
            let res = js_ctx
                .async_with(async |c| -> Result<bool, String> {
                    bridge_bus::install(&c).map_err(|e| e.to_string())?;
                    bridge_io::install(&c).map_err(|e| e.to_string())?;
                    bridge_tui::install(&c).map_err(|e| e.to_string())?;
                    c.eval::<(), _>(PRELUDE_JS)
                        .catch(&c)
                        .map_err(format_caught)?;

                    let (evaluated, eval_prom) = Module::declare(c.clone(), ENTRY_MODULE, main_src)
                        .and_then(Module::eval)
                        .catch(&c)
                        .map_err(format_caught)?;
                    eval_prom
                        .into_future::<()>()
                        .await
                        .catch(&c)
                        .map_err(format_caught)?;

                    let module = evaluated.namespace().catch(&c).map_err(format_caught)?;
                    if let Ok(start_fn) = module.get::<_, Function<'_>>("start") {
                        let ctx_val: rquickjs::Value<'_> = c
                            .eval("__ride_make_ctx()")
                            .catch(&c)
                            .map_err(format_caught)?;
                        let call_res: rquickjs::Value<'_> =
                            start_fn.call((ctx_val,)).catch(&c).map_err(format_caught)?;
                        if let Some(prom) = call_res.as_promise() {
                            prom.clone()
                                .into_future::<()>()
                                .await
                                .catch(&c)
                                .map_err(format_caught)?;
                        }
                    }
                    Ok(c.eval::<bool, _>("__ride_has_active_timers()")
                        .unwrap_or(false))
                })
                .await;
            res.map_err(|e| e.to_string()).and_then(|r| r)
        };

        let has_timers = match boot_res {
            Ok(t) => t,
            Err(err) => {
                handles::append_runtime_log("error", &format!("startup failed: {err}"));
                return Err(err);
            }
        };
        if !has_timers && !handles::should_stay_alive() {
            drop(_http_guard);
            drop(http_worker);
            drop(driver);
            return Ok(());
        }

        handles::mark_ready_if_needed();
        handles::wait_teardown().await;
        drop(_http_guard);
        drop(http_worker);
        drop(driver);
        Ok(())
    }
}

impl HttpHandler for JsRuntimeComponent {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        let method = method_str(&request.get_method());
        let target = request
            .get_path_with_query()
            .unwrap_or_else(|| "/".to_string());
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target, String::new()),
        };
        let is_head = method == "HEAD";
        let headers: HashMap<String, String> = request
            .get_headers()
            .copy_all()
            .into_iter()
            .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
            .collect();
        let body = consume_req_body(request).await?;

        if handles::has_http_handler() {
            let meta_json = json!({
                "method": method,
                "path": path,
                "query": query,
                "headers": headers,
            })
            .to_string();
            match dispatch_http_via_worker(meta_json, body).await {
                Ok(Some((resp_meta, resp_body))) => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&resp_meta).unwrap_or_else(|_| json!({}));
                    let status =
                        parsed.get("status").and_then(|v| v.as_u64()).unwrap_or(200) as u16;
                    let mut hdrs: Vec<(String, Vec<u8>)> = parsed
                        .get("headers")
                        .and_then(|v| v.as_object())
                        .map(|m| {
                            m.iter()
                                .map(|(k, v)| {
                                    (
                                        k.to_ascii_lowercase(),
                                        v.as_str().unwrap_or_default().as_bytes().to_vec(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let body_len = resp_body.len();
                    if !hdrs.iter().any(|(k, _)| k == "content-length") {
                        hdrs.push(("content-length".into(), body_len.to_string().into_bytes()));
                    }
                    let out = if is_head { Vec::new() } else { resp_body };
                    return build_http_response(status, hdrs, out);
                }
                Ok(None) => {}
                Err(err) => {
                    handles::append_runtime_log("error", &format!("http {method} {path}: {err}"));
                    return build_http_response(
                        500,
                        vec![("content-type".into(), b"text/plain; charset=utf-8".to_vec())],
                        err.into_bytes(),
                    );
                }
            }
        }

        let (status, mime, cache, bytes) = bridge_io::serve_static_ui_asset(&path, is_head);
        let hdrs = vec![
            ("content-type".into(), mime.as_bytes().to_vec()),
            ("cache-control".into(), cache.as_bytes().to_vec()),
            (
                "content-length".into(),
                bytes.len().to_string().into_bytes(),
            ),
            ("x-content-type-options".into(), b"nosniff".to_vec()),
        ];
        build_http_response(status, hdrs, bytes)
    }
}

fn method_str(m: &Method) -> String {
    match m {
        Method::Get => "GET".into(),
        Method::Head => "HEAD".into(),
        Method::Post => "POST".into(),
        Method::Put => "PUT".into(),
        Method::Delete => "DELETE".into(),
        Method::Connect => "CONNECT".into(),
        Method::Options => "OPTIONS".into(),
        Method::Trace => "TRACE".into(),
        Method::Patch => "PATCH".into(),
        Method::Other(s) => s.to_ascii_uppercase(),
    }
}

async fn consume_req_body(request: Request) -> Result<Vec<u8>, ErrorCode> {
    let (done_tx, done_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut stream, _trailers) = Request::consume_body(request, done_rx);
    let mut out = Vec::new();
    loop {
        let (state, chunk) = stream.read(Vec::with_capacity(4096)).await;
        if out.len().saturating_add(chunk.len()) > MAX_REQ_BODY_BYTES {
            let _ = done_tx.write(Ok(())).await;
            return Err(ErrorCode::HttpRequestBodySize(Some(
                MAX_REQ_BODY_BYTES as u64,
            )));
        }
        out.extend_from_slice(&chunk);
        if matches!(state, StreamResult::Dropped) {
            break;
        }
    }
    let _ = done_tx.write(Ok(())).await;
    Ok(out)
}

fn build_http_response(
    status: u16,
    hdrs: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
) -> Result<Response, ErrorCode> {
    let headers = Fields::from_list(&hdrs)
        .map_err(|e| ErrorCode::InternalError(Some(format!("invalid response headers: {e:?}"))))?;
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (resp, _done) = if body.is_empty() {
        drop(spawn_local(async move {
            let _ = trailers_tx.write(Ok(None)).await;
        }));
        Response::new(headers, None, trailers_rx)
    } else {
        let (mut body_tx, body_rx) = wit_stream::new::<u8>();
        let pair = Response::new(headers, Some(body_rx), trailers_rx);
        drop(spawn_local(async move {
            let _ = body_tx.write_all(body).await;
            drop(body_tx);
            let _ = trailers_tx.write(Ok(None)).await;
        }));
        pair
    };
    let _ = resp.set_status_code(status);
    Ok(resp)
}

export!(JsRuntimeComponent);

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn poll_ready<F: Future>(fut: F) -> F::Output {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut fut = pin!(fut);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    #[test]
    fn assets_loader_resolves_relative_and_blocks_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("lib");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("helper.js"), b"export const answer = 42;\n").unwrap();
        std::fs::write(
            tmp.path().join("main.js"),
            b"import { answer } from './lib/helper';\nexport function run() { return answer; }\n",
        )
        .unwrap();

        let loader = AssetsLoader::new(tmp.path());
        assert_eq!(
            loader.resolve_virtual("/assets/main.js", "./lib/helper"),
            Some("/assets/lib/helper.js".to_string())
        );
        assert_eq!(
            loader.resolve_virtual("/assets/lib/helper.js", "../main.js"),
            Some("/assets/main.js".to_string())
        );
        assert_eq!(
            loader.resolve_virtual("/assets/main.js", "../../etc/passwd"),
            None
        );

        poll_ready(async {
            let rt = AsyncRuntime::new().unwrap();
            rt.set_loader(loader.clone(), loader).await;
            let ctx = AsyncContext::full(&rt).await.unwrap();
            let main_src = std::fs::read(tmp.path().join("main.js")).unwrap();
            let out: i32 = ctx
                .async_with(async |c| {
                    let (evaluated, eval_prom) = Module::declare(c.clone(), ENTRY_MODULE, main_src)
                        .and_then(Module::eval)
                        .unwrap();
                    eval_prom.into_future::<()>().await.unwrap();
                    let ns = evaluated.namespace().unwrap();
                    let run_fn: Function<'_> = ns.get("run").unwrap();
                    run_fn.call::<_, i32>(()).unwrap()
                })
                .await
                .unwrap();
            assert_eq!(out, 42);
        });
    }

    #[test]
    fn http_queue_dispatches_and_closes_pending_on_guard_drop() {
        let guard = open_http_queue();
        let mut req_fut = Box::pin(dispatch_http_via_worker(
            "{\"method\":\"GET\",\"path\":\"/api/echo\"}".into(),
            b"hi".to_vec(),
        ));
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(matches!(req_fut.as_mut().poll(&mut cx), Poll::Pending));

        let job = poll_ready(next_http_job()).expect("queued job");
        assert_eq!(job.body, b"hi");
        finish_http_job(
            &job.reply,
            Ok(Some(("{\"status\":200}".into(), b"ok".to_vec()))),
        );
        assert_eq!(
            poll_ready(req_fut),
            Ok(Some(("{\"status\":200}".into(), b"ok".to_vec())))
        );

        let mut pending = Box::pin(dispatch_http_via_worker("{}".into(), Vec::new()));
        assert!(matches!(pending.as_mut().poll(&mut cx), Poll::Pending));
        drop(guard);
        assert_eq!(poll_ready(pending), Ok(None));
    }

    #[test]
    fn runtime_log_caps_size_on_newline_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let log_path = tmp.path().join(".ride-js.log");
        let chunk = "x".repeat(200);
        for _ in 0..400 {
            handles::append_runtime_log_to(&log_path, "info", &chunk);
        }
        let bytes = std::fs::read(&log_path).unwrap();
        assert!(bytes.len() <= 64 * 1024, "log size {}", bytes.len());
        let text = String::from_utf8(bytes).expect("valid utf8");
        assert!(
            text.starts_with("[#"),
            "expected line boundary: {}",
            &text[..text.len().min(32)]
        );
    }

    #[test]
    fn ephemeral_async_with_hands_scheduler_waker_back_to_driver() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::task::{RawWaker, RawWakerVTable};

        fn counting_waker(counter: Arc<AtomicUsize>) -> Waker {
            unsafe fn clone_fn(ptr: *const ()) -> RawWaker {
                // SAFETY: `ptr` originates from `Arc::into_raw` of an `AtomicUsize`.
                let c = unsafe { Arc::from_raw(ptr.cast::<AtomicUsize>()) };
                let cloned = Arc::clone(&c);
                std::mem::forget(c);
                RawWaker::new(Arc::into_raw(cloned).cast(), &VTABLE)
            }
            unsafe fn wake_fn(ptr: *const ()) {
                // SAFETY: `wake` consumes one owned `Arc` reference created by `counting_waker`.
                let c = unsafe { Arc::from_raw(ptr.cast::<AtomicUsize>()) };
                c.fetch_add(1, Ordering::SeqCst);
            }
            unsafe fn wake_by_ref_fn(ptr: *const ()) {
                // SAFETY: `ptr` remains alive for the duration of the borrowed `Waker`.
                let c = unsafe { &*ptr.cast::<AtomicUsize>() };
                c.fetch_add(1, Ordering::SeqCst);
            }
            unsafe fn drop_fn(ptr: *const ()) {
                // SAFETY: `drop` consumes one owned `Arc` reference created by `counting_waker`.
                drop(unsafe { Arc::from_raw(ptr.cast::<AtomicUsize>()) });
            }
            static VTABLE: RawWakerVTable =
                RawWakerVTable::new(clone_fn, wake_fn, wake_by_ref_fn, drop_fn);
            // SAFETY: `VTABLE` fulfills `RawWaker` cloning/waking/dropping invariants using `Arc`.
            unsafe { Waker::from_raw(RawWaker::new(Arc::into_raw(counter).cast(), &VTABLE)) }
        }

        let rt = AsyncRuntime::new().unwrap();
        let ctx = poll_ready(AsyncContext::full(&rt)).unwrap();

        let ready = Arc::new(AtomicBool::new(false));
        let waiter: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let r_clone = Arc::clone(&ready);
        let w_clone = Arc::clone(&waiter);
        poll_ready(ctx.async_with(async |c| {
            c.globals()
                .set(
                    "__test_wait",
                    rquickjs::prelude::Func::from(rquickjs::prelude::Async(move || {
                        let r = Arc::clone(&r_clone);
                        let w = Arc::clone(&w_clone);
                        async move {
                            poll_fn(|cx| {
                                if r.load(Ordering::SeqCst) {
                                    Poll::Ready(())
                                } else {
                                    *w.lock().unwrap() = Some(cx.waker().clone());
                                    Poll::Pending
                                }
                            })
                            .await;
                        }
                    })),
                )
                .unwrap();
            c.eval::<(), _>("(async () => { await __test_wait(); globalThis.__done = 99; })();")
                .unwrap();
        }))
        .unwrap();

        let driver_wakes = Arc::new(AtomicUsize::new(0));
        let driver_waker = counting_waker(Arc::clone(&driver_wakes));
        let mut driver_cx = Context::from_waker(&driver_waker);
        let mut driver_fut = pin!(drive_runtime_loop(rt.clone()));
        assert!(matches!(
            driver_fut.as_mut().poll(&mut driver_cx),
            Poll::Pending
        ));

        let eph_wakes = Arc::new(AtomicUsize::new(0));
        let eph_waker = counting_waker(Arc::clone(&eph_wakes));
        let mut eph_cx = Context::from_waker(&eph_waker);
        let before_eph = driver_wakes.load(Ordering::SeqCst);
        let mut eph_fut = Box::pin(async {
            let _g = WakeDriverGuard;
            let r = ctx
                .async_with(async |c| c.eval::<i32, _>("1 + 1").unwrap())
                .await;
            r.unwrap()
        });
        assert!(matches!(eph_fut.as_mut().poll(&mut eph_cx), Poll::Ready(2)));
        drop(eph_fut);
        assert!(
            driver_wakes.load(Ordering::SeqCst) > before_eph,
            "dropping WakeDriverGuard must wake the persistent driver"
        );

        assert!(matches!(
            driver_fut.as_mut().poll(&mut driver_cx),
            Poll::Pending
        ));
        let before_fire = driver_wakes.load(Ordering::SeqCst);
        let before_eph_fire = eph_wakes.load(Ordering::SeqCst);
        ready.store(true, Ordering::SeqCst);
        if let Some(w) = waiter.lock().unwrap().take() {
            w.wake();
        }
        assert!(
            driver_wakes.load(Ordering::SeqCst) > before_fire,
            "driver must receive background wakeup"
        );
        assert_eq!(
            eph_wakes.load(Ordering::SeqCst),
            before_eph_fire,
            "ephemeral HTTP waker must not steal background wakeups"
        );
        assert!(matches!(
            driver_fut.as_mut().poll(&mut driver_cx),
            Poll::Pending
        ));
        let done: i32 =
            poll_ready(ctx.async_with(async |c| c.eval("globalThis.__done").unwrap())).unwrap();
        assert_eq!(done, 99);
    }

    #[test]
    fn prelude_url_search_params_and_http_query_helpers_parse_cleanly() {
        let rt = AsyncRuntime::new().unwrap();
        let ctx = poll_ready(AsyncContext::full(&rt)).unwrap();
        let out: String = poll_ready(ctx.async_with(async |c| {
            c.eval::<(), _>(PRELUDE_JS).unwrap();
            let res: rquickjs::Value<'_> = c
                .eval(
                    r#"
                    (async () => {
                      const p = new URLSearchParams("?msg=%E4%BD%A0%E5%A5%BD+world&tag=a&tag=b&bad=%ZZ");
                      let captured = null;
                      globalThis.__ride_http_mark_handler = () => {};
                      ride.http.onRequest((req) => {
                        captured = {
                          query: req.query,
                          msg: req.queryParams.msg,
                          tags: req.searchParams.getAll("tag"),
                          hasBad: req.searchParams.has("bad"),
                          bad: req.queryParams.bad,
                        };
                        return ride.http.json({ ok: true });
                      });
                      await globalThis.__ride_dispatch_http(
                        JSON.stringify({
                          method: "GET",
                          path: "/api/echo",
                          query: "msg=hello+world&tag=a&tag=b&bad=%ZZ",
                          headers: {},
                        }),
                        new Uint8Array(0),
                      );
                      return JSON.stringify({
                        utf8: p.get("msg"),
                        allTags: p.getAll("tag"),
                        bad: p.get("bad"),
                        encoded: p.toString(),
                        captured,
                      });
                    })()
                    "#,
                )
                .unwrap();
            res.into_promise()
                .unwrap()
                .into_future::<String>()
                .await
                .unwrap()
        }))
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["utf8"], "你好 world");
        assert_eq!(parsed["allTags"], json!(["a", "b"]));
        assert_eq!(parsed["bad"], "%ZZ");
        assert_eq!(
            parsed["captured"]["query"],
            "msg=hello+world&tag=a&tag=b&bad=%ZZ"
        );
        assert_eq!(parsed["captured"]["msg"], "hello world");
        assert_eq!(parsed["captured"]["tags"], json!(["a", "b"]));
        assert_eq!(parsed["captured"]["hasBad"], true);
        assert_eq!(parsed["captured"]["bad"], "%ZZ");
    }
}
