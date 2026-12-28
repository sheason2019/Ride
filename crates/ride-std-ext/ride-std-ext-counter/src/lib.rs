//! Example shared counter MiniApp module for `ride-std-chat`.
//!
//! - Subscribes to `ghcr.io/sheason2019/ride-std-chat#ext/miniapps` over the
//!   Ride bus so `ride-std-chat` discovers the Counter MiniApp automatically.
//! - Serves its UI assets from `/assets` alongside `/api/counter` HTTP endpoints
//!   on its isolated module subdomain without claiming a top-level Central entry.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::json;
use wit_bindgen::rt::async_support::{StreamResult, spawn_local};

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-counter/counter-guest@0.1.0",
    generate_all,
});

pub(crate) mod contract {
    ride_contract::generate!("module.json");
}

use exports::ride::kernel::module_guest::Guest as ModuleGuest;
use exports::wasi::http::handler::Guest as HttpHandler;
use ride::kernel::bus::{self, ModuleContext};
use ride::kernel::sys::NodeRole;
use wasi::http::types::{ErrorCode, Fields, Method, Request, Response};

const ASSETS_DIR: &str = "/assets";

static COUNTER_VALUE: AtomicI64 = AtomicI64::new(0);

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum CounterCommand {
    Increment {
        #[serde(default = "default_delta")]
        delta: i64,
    },
    Decrement {
        #[serde(default = "default_delta")]
        delta: i64,
    },
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CounterSnapshot {
    count: i64,
}

fn default_delta() -> i64 {
    1
}

fn apply_counter_command(counter: &AtomicI64, cmd: CounterCommand) -> i64 {
    match cmd {
        CounterCommand::Increment { delta } => {
            let mut cur = counter.load(Ordering::Acquire);
            loop {
                let next = cur.saturating_add(delta);
                match counter.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => return next,
                    Err(actual) => cur = actual,
                }
            }
        }
        CounterCommand::Decrement { delta } => {
            let mut cur = counter.load(Ordering::Acquire);
            loop {
                let next = cur.saturating_sub(delta);
                match counter.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => return next,
                    Err(actual) => cur = actual,
                }
            }
        }
        CounterCommand::Reset => {
            counter.store(0, Ordering::Release);
            0
        }
    }
}

fn miniapps_descriptor_bytes() -> Vec<u8> {
    json!({
        "miniapps": [
            {
                "id": "counter",
                "title": "Counter",
                "title_i18n": { "zh": "计数器" },
                "description": "Shared counter MiniApp example",
                "description_i18n": { "zh": "共享计数器 MiniApp 示例" },
                "icon": "hash",
                "path": "/",
                "order": 10
            }
        ]
    })
    .to_string()
    .into_bytes()
}

pub struct CounterComponent;

impl ModuleGuest for CounterComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Central {
            return Ok(());
        }
        let mut miniapps_rx =
            bus::subscribe(contract::channels::CHAT_EXT_MINIAPPS.to_string()).await?;
        let mut licenses_rx =
            bus::subscribe(contract::channels::KERNEL_EXT_LICENSES.to_string()).await?;
        let payload = miniapps_descriptor_bytes();
        spawn_local(async move {
            while let Some(delivery) = miniapps_rx.next().await {
                delivery.reply(&payload);
            }
        });
        spawn_local(async move {
            while let Some(delivery) = licenses_rx.next().await {
                delivery.reply(include_bytes!(concat!(env!("OUT_DIR"), "/licenses.json")));
            }
        });
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

impl HttpHandler for CounterComponent {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        let method = request.get_method();
        let target = request
            .get_path_with_query()
            .unwrap_or_else(|| "/".to_string());
        let path = target.split('?').next().unwrap_or("/");

        match (&method, path) {
            (Method::Get, "/api/counter") => {
                let snap = CounterSnapshot {
                    count: COUNTER_VALUE.load(Ordering::Acquire),
                };
                json_response(200, &snap)
            }
            (Method::Post, "/api/counter") => {
                let Some(body) = consume_body(request).await? else {
                    return json_response(413, &json!({ "error": "request body too large" }));
                };
                match serde_json::from_slice::<CounterCommand>(&body) {
                    Ok(cmd) => {
                        let count = apply_counter_command(&COUNTER_VALUE, cmd);
                        json_response(200, &CounterSnapshot { count })
                    }
                    Err(err) => json_response(400, &json!({ "error": err.to_string() })),
                }
            }
            (Method::Get | Method::Head, asset_path) => serve_asset(
                Path::new(ASSETS_DIR),
                asset_path,
                matches!(method, Method::Head),
            ),
            _ => send_response(
                405,
                "text/plain; charset=utf-8",
                None,
                b"method not allowed".len(),
                Some(b"method not allowed".to_vec()),
            ),
        }
    }
}

const MAX_BODY_BYTES: usize = 64 * 1024;

async fn consume_body(request: Request) -> Result<Option<Vec<u8>>, ErrorCode> {
    let (done_tx, done_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut stream, trailers_rx) = Request::consume_body(request, done_rx);
    let mut bytes = Vec::new();
    let mut too_large = false;
    loop {
        let (status, chunk) = stream.read(Vec::with_capacity(4096)).await;
        if !too_large {
            if bytes.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                too_large = true;
                bytes.clear();
            } else {
                bytes.extend_from_slice(&chunk);
            }
        }
        if matches!(status, StreamResult::Dropped) {
            break;
        }
    }
    let _ = done_tx.write(Ok(())).await;
    trailers_rx.await?;
    Ok((!too_large).then_some(bytes))
}

fn json_response<T: Serialize>(status: u16, value: &T) -> Result<Response, ErrorCode> {
    let body =
        serde_json::to_vec(value).map_err(|err| ErrorCode::InternalError(Some(err.to_string())))?;
    send_response(
        status,
        "application/json; charset=utf-8",
        Some("no-cache"),
        body.len(),
        Some(body),
    )
}

fn send_response(
    status: u16,
    mime: &str,
    cache_control: Option<&str>,
    content_len: usize,
    body: Option<Vec<u8>>,
) -> Result<Response, ErrorCode> {
    let mut entries = vec![
        ("content-type".to_string(), mime.as_bytes().to_vec()),
        (
            "content-length".to_string(),
            content_len.to_string().into_bytes(),
        ),
        ("x-content-type-options".to_string(), b"nosniff".to_vec()),
    ];
    if let Some(cache) = cache_control {
        entries.push(("cache-control".to_string(), cache.as_bytes().to_vec()));
    }
    let headers = Fields::from_list(&entries).map_err(|err| {
        ErrorCode::InternalError(Some(format!("invalid response headers: {err:?}")))
    })?;
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));

    let payload = body.filter(|bytes| !bytes.is_empty());
    let (resp, _done) = match payload {
        Some(bytes) => {
            let (mut body_tx, body_rx) = wit_stream::new::<u8>();
            let pair = Response::new(headers, Some(body_rx), trailers_rx);
            drop(spawn_local(async move {
                let _ = body_tx.write_all(bytes).await;
                drop(body_tx);
                let _ = trailers_tx.write(Ok(None)).await;
            }));
            pair
        }
        None => {
            drop(spawn_local(async move {
                let _ = trailers_tx.write(Ok(None)).await;
            }));
            Response::new(headers, None, trailers_rx)
        }
    };
    resp.set_status_code(status)
        .map_err(|()| ErrorCode::InternalError(Some("invalid status".into())))?;
    Ok(resp)
}

fn safe_asset_path(root: &Path, raw_path: &str) -> Option<PathBuf> {
    let rel = raw_path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    if rel.contains('\0') || rel.contains('\\') {
        return None;
    }
    let mut out = root.to_path_buf();
    let mut has_seg = false;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                out.push(seg);
                has_seg = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    has_seg.then_some(out)
}

fn mime_for_asset(path: &Path) -> &'static str {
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
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn serve_asset(root: &Path, raw_path: &str, head_only: bool) -> Result<Response, ErrorCode> {
    let decoded = percent_decode(raw_path);
    let Some(file_path) = safe_asset_path(root, &decoded) else {
        return send_response(
            403,
            "text/plain; charset=utf-8",
            None,
            b"forbidden".len(),
            Some(b"forbidden".to_vec()),
        );
    };
    let bytes = match std::fs::read(&file_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return send_response(
                404,
                "text/plain; charset=utf-8",
                None,
                b"not found".len(),
                Some(b"not found".to_vec()),
            );
        }
        Err(err) => {
            let msg = format!("asset read error: {err}").into_bytes();
            return send_response(500, "text/plain; charset=utf-8", None, msg.len(), Some(msg));
        }
    };
    let mime = mime_for_asset(&file_path);
    let cache = if file_path.extension().and_then(|s| s.to_str()) == Some("html") {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    let len = bytes.len();
    send_response(200, mime, Some(cache), len, (!head_only).then_some(bytes))
}

export!(CounterComponent);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_commands_increment_decrement_and_reset_with_saturation() {
        let counter = AtomicI64::new(0);
        assert_eq!(
            apply_counter_command(&counter, CounterCommand::Increment { delta: 1 }),
            1
        );
        assert_eq!(
            apply_counter_command(&counter, CounterCommand::Increment { delta: 4 }),
            5
        );
        assert_eq!(
            apply_counter_command(&counter, CounterCommand::Decrement { delta: 2 }),
            3
        );
        assert_eq!(apply_counter_command(&counter, CounterCommand::Reset), 0);

        counter.store(i64::MAX, Ordering::Release);
        assert_eq!(
            apply_counter_command(&counter, CounterCommand::Increment { delta: 10 }),
            i64::MAX
        );
    }

    #[test]
    fn miniapps_descriptor_serializes_expected_shape() {
        let parsed: serde_json::Value =
            serde_json::from_slice(&miniapps_descriptor_bytes()).expect("valid json");
        let list = parsed["miniapps"].as_array().expect("miniapps array");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], "counter");
        assert_eq!(list[0]["path"], "/");
        assert_eq!(list[0]["title_i18n"]["zh"], "计数器");
    }

    #[test]
    fn safe_asset_path_maps_root_and_blocks_traversal() {
        let root = Path::new("/assets");
        assert_eq!(
            safe_asset_path(root, "/"),
            Some(PathBuf::from("/assets/index.html"))
        );
        assert_eq!(
            safe_asset_path(root, "/assets/app.js"),
            Some(PathBuf::from("/assets/assets/app.js"))
        );
        assert_eq!(safe_asset_path(root, "/../secret"), None);
        assert_eq!(safe_asset_path(root, "/assets\\bad"), None);
    }
}
