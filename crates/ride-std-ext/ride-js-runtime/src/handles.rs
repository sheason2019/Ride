//! Thread-local resource handle table and byte/envelope conversion helpers
//! for the QuickJS <-> WIT boundary.
//!
//! Async host functions return `Ok(envelope)` instead of throwing opaque Rust
//! `rquickjs::Error` values so `prelude.js` can raise real JS `Error` objects
//! with call-site stack traces.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const RUNTIME_LOG_PATH: &str = "/module/.ride-js.log";
const MAX_LOG_BYTES: usize = 64 * 1024;
const KEEP_LOG_BYTES: usize = 32 * 1024;

static HAS_HTTP_HANDLER: AtomicBool = AtomicBool::new(false);
static LOG_SEQ: AtomicU64 = AtomicU64::new(0);

use rquickjs::{Array, Ctx, FromJs, IntoJs, Result as JsResult, TypedArray, Value};
use wit_bindgen::rt::async_support::{StreamReader, StreamWriter};

use crate::ride::kernel::bus::{Delivery, LivelinessEvent, LivelinessToken, ModuleContext};
use crate::ride::kernel::process::ProcessEvent;
use crate::ride::ratatui::dom::{Node as TuiNode, Surface as TuiSurface};
use crate::ride::ratatui::types::UiEvent as TuiUiEvent;
use rusqlite::Connection as SqliteConn;

/// Byte vector marshaled to/from JS `Uint8Array` (also accepts `ArrayBuffer`).
#[derive(Debug, Clone, Default)]
pub struct JsBytes(pub Vec<u8>);

impl<'js> IntoJs<'js> for JsBytes {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        TypedArray::<u8>::new(ctx.clone(), self.0).map(|a| a.into_value())
    }
}

impl<'js> FromJs<'js> for JsBytes {
    fn from_js(_ctx: &Ctx<'js>, value: Value<'js>) -> JsResult<Self> {
        if value.is_null() || value.is_undefined() {
            return Ok(Self(Vec::new()));
        }
        if let Some(obj) = value.as_object() {
            if let Some(ta) = obj.as_typed_array::<u8>() {
                // SAFETY: we immediately copy the byte slice into an owned Vec
                // without re-entering JS or mutating the buffer.
                let bytes = unsafe { ta.as_bytes() };
                return Ok(Self(bytes.map(<[u8]>::to_vec).unwrap_or_default()));
            }
            if let Some(ab) = obj.as_array_buffer() {
                // SAFETY: we immediately copy the byte slice into an owned Vec
                // without re-entering JS or mutating the buffer.
                let bytes = unsafe { ab.as_bytes() };
                return Ok(Self(bytes.map(<[u8]>::to_vec).unwrap_or_default()));
            }
        }
        Err(rquickjs::Error::FromJs {
            from: value.type_name(),
            to: "Uint8Array | ArrayBuffer",
            message: Some("expected Uint8Array or ArrayBuffer".into()),
        })
    }
}

fn to_js_array<'js>(
    ctx: &Ctx<'js>,
    push: impl FnOnce(&Array<'js>) -> JsResult<()>,
) -> JsResult<Value<'js>> {
    let arr = Array::new(ctx.clone())?;
    push(&arr)?;
    Ok(arr.into_value())
}

/// `[ok, json_or_err]`
pub struct JsonReply(pub bool, pub String);

impl<'js> IntoJs<'js> for JsonReply {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        to_js_array(ctx, |arr| {
            arr.set(0, self.0)?;
            arr.set(1, self.1)?;
            Ok(())
        })
    }
}

/// `[ok, bytes, err]`
pub struct BytesReply(pub bool, pub JsBytes, pub String);

impl<'js> IntoJs<'js> for BytesReply {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        to_js_array(ctx, |arr| {
            arr.set(0, self.0)?;
            arr.set(1, self.1)?;
            arr.set(2, self.2)?;
            Ok(())
        })
    }
}

/// `[ok, done, bytes, err]`
pub struct StreamReply(pub bool, pub bool, pub JsBytes, pub String);

impl<'js> IntoJs<'js> for StreamReply {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        to_js_array(ctx, |arr| {
            arr.set(0, self.0)?;
            arr.set(1, self.1)?;
            arr.set(2, self.2)?;
            arr.set(3, self.3)?;
            Ok(())
        })
    }
}

/// `[done, meta_json, bytes]`
pub struct DeliveryReply(pub bool, pub String, pub JsBytes);

impl<'js> IntoJs<'js> for DeliveryReply {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        to_js_array(ctx, |arr| {
            arr.set(0, self.0)?;
            arr.set(1, self.1)?;
            arr.set(2, self.2)?;
            Ok(())
        })
    }
}

/// `[ok, meta_json, bytes, err]`
pub struct FetchReply(pub bool, pub String, pub JsBytes, pub String);

impl<'js> IntoJs<'js> for FetchReply {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        to_js_array(ctx, |arr| {
            arr.set(0, self.0)?;
            arr.set(1, self.1)?;
            arr.set(2, self.2)?;
            arr.set(3, self.3)?;
            Ok(())
        })
    }
}

pub struct SqliteHandle {
    pub conn: SqliteConn,
    pub path: Option<std::path::PathBuf>,
}

#[derive(Default)]
pub struct Slab {
    next_id: u64,
    pub module_ctx: Option<ModuleContext>,
    pub ready_called: bool,
    pub has_ratatui: bool,
    pub deliveries: HashMap<u64, Delivery>,
    pub delivery_streams: HashMap<u64, StreamReader<Delivery>>,
    pub chunk_streams: HashMap<u64, StreamReader<Result<Vec<u8>, String>>>,
    pub liveliness_tokens: HashMap<u64, LivelinessToken>,
    pub liveliness_streams: HashMap<u64, StreamReader<LivelinessEvent>>,
    pub sqlite_conns: HashMap<u64, SqliteHandle>,
    pub process_events: HashMap<u64, StreamReader<ProcessEvent>>,
    pub process_stdins: HashMap<u64, StreamWriter<String>>,
    pub tui_route_streams: HashMap<u64, StreamReader<TuiSurface>>,
    pub tui_surfaces: HashMap<u64, TuiSurface>,
    pub tui_event_streams: HashMap<u64, StreamReader<TuiUiEvent>>,
    pub tui_nodes: HashMap<u64, TuiNode>,
}

impl Slab {
    pub fn alloc(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    pub fn sqlite_path_in_use(&self, path: &Path) -> bool {
        self.sqlite_conns
            .values()
            .any(|handle| handle.path.as_deref() == Some(path))
    }
}

thread_local! {
    static SLAB: RefCell<Slab> = RefCell::new(Slab::default());
    static INIT_DONE: Cell<bool> = const { Cell::new(false) };
}

pub fn with_slab<R>(f: impl FnOnce(&mut Slab) -> R) -> R {
    SLAB.with(|cell| f(&mut cell.borrow_mut()))
}

pub fn set_module_context(ctx: ModuleContext) {
    let has_ratatui = ctx.has_extension("ride:ratatui@0.1.2");
    with_slab(|s| {
        s.module_ctx = Some(ctx);
        s.has_ratatui = has_ratatui;
    });
    INIT_DONE.with(|c| c.set(true));
}

pub fn has_ratatui() -> bool {
    with_slab(|s| s.has_ratatui)
}

pub fn has_http_handler() -> bool {
    HAS_HTTP_HANDLER.load(Ordering::Acquire)
}

pub fn set_has_http_handler(val: bool) {
    HAS_HTTP_HANDLER.store(val, Ordering::Release);
}

pub fn append_runtime_log(level: &str, msg: &str) {
    append_runtime_log_to(Path::new(RUNTIME_LOG_PATH), level, msg);
}

pub fn append_runtime_log_to(path: &Path, level: &str, msg: &str) {
    let seq = LOG_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let body = msg.trim_end_matches('\n');
    let line = format!("[#{seq} {level}] {body}\n");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
    let len = path.metadata().map(|m| m.len() as usize).unwrap_or(0);
    if len > MAX_LOG_BYTES
        && let Ok(bytes) = std::fs::read(path)
    {
        let start = bytes.len().saturating_sub(KEEP_LOG_BYTES);
        let cut = bytes[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(start, |off| start + off + 1);
        let _ = std::fs::write(path, &bytes[cut..]);
    }
}

pub fn should_stay_alive() -> bool {
    has_http_handler()
        || with_slab(|s| {
            s.ready_called
                || !s.delivery_streams.is_empty()
                || !s.liveliness_tokens.is_empty()
                || !s.liveliness_streams.is_empty()
                || !s.tui_route_streams.is_empty()
        })
}

pub fn reset_slab() {
    HAS_HTTP_HANDLER.store(false, Ordering::Release);
    with_slab(|s| *s = Slab::default());
    INIT_DONE.with(|c| c.set(false));
}

pub fn mark_ready_if_needed() {
    with_slab(|s| {
        if !s.ready_called {
            if let Some(ctx) = &s.module_ctx {
                ctx.ready();
            }
            s.ready_called = true;
        }
    });
}

pub async fn wait_teardown() {
    let ctx = with_slab(|s| s.module_ctx.take());
    if let Some(ctx) = ctx {
        ctx.wait_teardown().await;
    }
}

pub fn close_handle(id: u64) -> bool {
    with_slab(|s| {
        s.deliveries.remove(&id).is_some()
            || s.delivery_streams.remove(&id).is_some()
            || s.chunk_streams.remove(&id).is_some()
            || s.liveliness_tokens.remove(&id).is_some()
            || s.liveliness_streams.remove(&id).is_some()
            || s.sqlite_conns.remove(&id).is_some()
            || s.process_events.remove(&id).is_some()
            || s.process_stdins.remove(&id).is_some()
            || s.tui_route_streams.remove(&id).is_some()
            || s.tui_surfaces.remove(&id).is_some()
            || s.tui_event_streams.remove(&id).is_some()
            || s.tui_nodes.remove(&id).is_some()
    })
}

pub fn ok_json(v: serde_json::Value) -> JsonReply {
    JsonReply(true, v.to_string())
}

pub fn err_json(msg: impl Into<String>) -> JsonReply {
    JsonReply(false, msg.into())
}
