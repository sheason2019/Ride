//! QuickJS bindings for `sqlite`, WASI filesystem, `sys`, `process`,
//! outbound `wasi:http/client`, and static `/assets/ui/**` hosting.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use base64::Engine;
use rquickjs::prelude::{Async, Func};
use rquickjs::{Ctx, Result as JsResult};
use serde::Deserialize;
use serde_json::{Value, json};
use wit_bindgen::rt::async_support::StreamResult;

use crate::handles::{
    BytesReply, FetchReply, JsBytes, JsonReply, err_json, ok_json, set_has_http_handler, with_slab,
};
use crate::ride::kernel::process::{self, ProcessEvent, SpawnRequest};
use crate::ride::kernel::sqlite::{Connection as SqliteConn, SqlResult, SqlStmt, SqlValue};
use crate::ride::kernel::sys;
use crate::wasi::http::client;
use crate::wasi::http::types::{Fields, Method, Request, Scheme};
use crate::{wit_future, wit_stream};

const UI_ASSETS_ROOT: &str = "/assets/ui";
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

pub fn install(ctx: &Ctx<'_>) -> JsResult<()> {
    install_sqlite(ctx)?;
    install_fs(ctx)?;
    install_sys_and_process(ctx)?;
    install_http(ctx)?;
    Ok(())
}

fn json_to_sql(v: &Value) -> Result<SqlValue, String> {
    match v {
        Value::Null => Ok(SqlValue::Null),
        Value::Bool(b) => Ok(SqlValue::Integer(i64::from(*b))),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(SqlValue::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(SqlValue::Real(f))
            } else {
                Err(format!("unsupported SQL number: {n}"))
            }
        }
        Value::String(s) => Ok(SqlValue::Text(s.clone())),
        Value::Object(map) => {
            if let Some(b64) = map.get("$blobBase64").and_then(Value::as_str) {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| format!("invalid $blobBase64: {e}"))?;
                Ok(SqlValue::Blob(bytes))
            } else {
                Ok(SqlValue::Text(v.to_string()))
            }
        }
        Value::Array(_) => Ok(SqlValue::Text(v.to_string())),
    }
}

fn sql_result_to_json(res: SqlResult) -> Value {
    let rows: Vec<Value> = res
        .rows
        .into_iter()
        .map(|row| {
            Value::Array(
                row.values
                    .into_iter()
                    .map(|val| match val {
                        SqlValue::Null => Value::Null,
                        SqlValue::Integer(i) => json!(i),
                        SqlValue::Real(f) => json!(f),
                        SqlValue::Text(s) => json!(s),
                        SqlValue::Blob(b) => json!({
                            "$blobBase64": base64::engine::general_purpose::STANDARD.encode(b)
                        }),
                    })
                    .collect(),
            )
        })
        .collect();
    json!({
        "rowsAffected": res.rows_affected,
        "rows": rows,
    })
}

fn install_sqlite(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_sqlite_open",
        Func::from(|path: String| -> JsonReply {
            match SqliteConn::open(&path) {
                Ok(conn) => {
                    let id = with_slab(|s| {
                        let id = s.alloc();
                        s.sqlite_conns.insert(id, conn);
                        id
                    });
                    ok_json(json!(id))
                }
                Err(e) => err_json(e),
            }
        }),
    )?;
    g.set(
        "__ride_sqlite_exec",
        Func::from(|id: u64, sql: String, params_json: String| -> JsonReply {
            let params: Vec<Value> = match serde_json::from_str(&params_json) {
                Ok(p) => p,
                Err(e) => return err_json(format!("invalid SQL params: {e}")),
            };
            let converted: Result<Vec<SqlValue>, String> = params.iter().map(json_to_sql).collect();
            let converted = match converted {
                Ok(v) => v,
                Err(e) => return err_json(e),
            };
            with_slab(|s| match s.sqlite_conns.get(&id) {
                Some(conn) => match conn.execute(&sql, &converted) {
                    Ok(res) => ok_json(sql_result_to_json(res)),
                    Err(e) => err_json(e),
                },
                None => err_json("sqlite connection closed"),
            })
        }),
    )?;
    g.set(
        "__ride_sqlite_exec_batch",
        Func::from(|id: u64, sql: String| -> JsonReply {
            with_slab(|s| match s.sqlite_conns.get(&id) {
                Some(conn) => match conn.execute_batch(&sql) {
                    Ok(()) => ok_json(Value::Null),
                    Err(e) => err_json(e),
                },
                None => err_json("sqlite connection closed"),
            })
        }),
    )?;
    g.set(
        "__ride_sqlite_transaction",
        Func::from(|id: u64, stmts_json: String| -> JsonReply {
            let raw: Vec<Value> = match serde_json::from_str(&stmts_json) {
                Ok(v) => v,
                Err(e) => return err_json(format!("invalid tx stmts: {e}")),
            };
            let mut stmts = Vec::with_capacity(raw.len());
            for item in raw {
                let Some(sql) = item.get("sql").and_then(Value::as_str) else {
                    return err_json("transaction statement missing `sql`");
                };
                let params_arr = item
                    .get("params")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let params: Result<Vec<SqlValue>, String> =
                    params_arr.iter().map(json_to_sql).collect();
                match params {
                    Ok(p) => stmts.push(SqlStmt {
                        sql: sql.to_string(),
                        params: p,
                    }),
                    Err(e) => return err_json(e),
                }
            }
            with_slab(|s| match s.sqlite_conns.get(&id) {
                Some(conn) => match conn.transaction(&stmts) {
                    Ok(list) => ok_json(Value::Array(
                        list.into_iter().map(sql_result_to_json).collect(),
                    )),
                    Err(e) => err_json(e),
                },
                None => err_json("sqlite connection closed"),
            })
        }),
    )?;
    g.set(
        "__ride_sqlite_backup_to",
        Func::from(|id: u64, dest: String| -> JsonReply {
            with_slab(|s| match s.sqlite_conns.get(&id) {
                Some(conn) => match conn.backup_to(&dest) {
                    Ok(()) => ok_json(Value::Null),
                    Err(e) => err_json(e),
                },
                None => err_json("sqlite connection closed"),
            })
        }),
    )?;
    Ok(())
}

fn norm_fs_path(raw: &str) -> PathBuf {
    if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        Path::new("/module").join(raw)
    }
}

fn install_fs(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_fs_read",
        Func::from(|path: String| -> BytesReply {
            match std::fs::read(norm_fs_path(&path)) {
                Ok(b) => BytesReply(true, JsBytes(b), String::new()),
                Err(e) => BytesReply(false, JsBytes::default(), e.to_string()),
            }
        }),
    )?;
    g.set(
        "__ride_fs_write",
        Func::from(|path: String, data: JsBytes| -> JsonReply {
            let p = norm_fs_path(&path);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&p, &data.0) {
                Ok(()) => ok_json(Value::Null),
                Err(e) => err_json(e.to_string()),
            }
        }),
    )?;
    g.set(
        "__ride_fs_exists",
        Func::from(|path: String| norm_fs_path(&path).exists()),
    )?;
    g.set(
        "__ride_fs_stat",
        Func::from(|path: String| -> JsonReply {
            match std::fs::metadata(norm_fs_path(&path)) {
                Ok(m) => ok_json(json!({
                    "isFile": m.is_file(),
                    "isDir": m.is_dir(),
                    "size": m.len(),
                })),
                Err(e) => err_json(e.to_string()),
            }
        }),
    )?;
    g.set(
        "__ride_fs_read_dir",
        Func::from(|path: String| -> JsonReply {
            let entries = match std::fs::read_dir(norm_fs_path(&path)) {
                Ok(it) => it,
                Err(e) => return err_json(e.to_string()),
            };
            let mut out = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
                out.push(json!({ "name": name, "isDir": is_dir }));
            }
            ok_json(Value::Array(out))
        }),
    )?;
    g.set(
        "__ride_fs_mkdir",
        Func::from(|path: String| -> JsonReply {
            match std::fs::create_dir_all(norm_fs_path(&path)) {
                Ok(()) => ok_json(Value::Null),
                Err(e) => err_json(e.to_string()),
            }
        }),
    )?;
    g.set(
        "__ride_fs_remove",
        Func::from(|path: String| -> JsonReply {
            let p = norm_fs_path(&path);
            let res = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            match res {
                Ok(()) => ok_json(Value::Null),
                Err(e) => err_json(e.to_string()),
            }
        }),
    )?;
    g.set(
        "__ride_fs_rename",
        Func::from(|from: String, to: String| -> JsonReply {
            match std::fs::rename(norm_fs_path(&from), norm_fs_path(&to)) {
                Ok(()) => ok_json(Value::Null),
                Err(e) => err_json(e.to_string()),
            }
        }),
    )?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsSpawnReq {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    cwd: Option<String>,
}

fn install_sys_and_process(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_sys_env",
        Func::from(|| -> String {
            let e = sys::env();
            json!({
                "cwd": e.cwd,
                "os": e.os,
                "arch": e.arch,
                "machineCode": e.machine_code,
                "connectId": e.connect_id,
            })
            .to_string()
        }),
    )?;
    g.set(
        "__ride_sys_host_fs_path",
        Func::from(|p: String| sys::host_fs_path(&p)),
    )?;
    g.set(
        "__ride_sys_unmap_host_path",
        Func::from(|p: String| sys::unmap_host_path(&p)),
    )?;
    g.set(
        "__ride_process_spawn",
        Func::from(Async(|req_json: String, with_stdin: bool| async move {
            let r: JsSpawnReq = match serde_json::from_str(&req_json) {
                Ok(v) => v,
                Err(e) => return err_json(format!("invalid spawn request: {e}")),
            };
            let (stdin_tx, stdin_rx) = if with_stdin {
                let (tx, rx) = wit_stream::new::<String>();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let req = SpawnRequest {
                command: r.command,
                args: r.args,
                env: r.env.into_iter().collect(),
                cwd: r.cwd,
            };
            match process::spawn(req, stdin_rx).await {
                Ok(events) => {
                    let (events_id, stdin_id) = with_slab(|s| {
                        let ev_id = s.alloc();
                        s.process_events.insert(ev_id, events);
                        let in_id = stdin_tx.map(|tx| {
                            let id = s.alloc();
                            s.process_stdins.insert(id, tx);
                            id
                        });
                        (ev_id, in_id)
                    });
                    ok_json(json!({ "eventsId": events_id, "stdinId": stdin_id }))
                }
                Err(e) => err_json(format!("{e:?}")),
            }
        })),
    )?;
    g.set(
        "__ride_process_next_event",
        Func::from(Async(|id: u64| async move {
            let Some(mut stream) = with_slab(|s| s.process_events.remove(&id)) else {
                return String::new();
            };
            let Some(ev) = stream.next().await else {
                return String::new();
            };
            with_slab(|s| s.process_events.insert(id, stream));
            match ev {
                ProcessEvent::Stdout(data) => json!({ "type": "stdout", "data": data }),
                ProcessEvent::Stderr(data) => json!({ "type": "stderr", "data": data }),
                ProcessEvent::Exit(code) => json!({ "type": "exit", "code": code }),
            }
            .to_string()
        })),
    )?;
    g.set(
        "__ride_process_write_stdin",
        Func::from(Async(|id: u64, line: String| async move {
            let Some(mut tx) = with_slab(|s| s.process_stdins.remove(&id)) else {
                return err_json("stdin closed");
            };
            tx.write_all(vec![line]).await;
            with_slab(|s| s.process_stdins.insert(id, tx));
            ok_json(Value::Null)
        })),
    )?;
    Ok(())
}

#[derive(Deserialize)]
struct JsFetchMeta {
    url: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
}

fn parse_method(m: Option<&str>) -> Method {
    match m.unwrap_or("GET").to_ascii_uppercase().as_str() {
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "PATCH" => Method::Patch,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        "GET" => Method::Get,
        other => Method::Other(other.to_string()),
    }
}

fn parse_url_parts(url: &str) -> Result<(Scheme, String, String), String> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        (Scheme::Https, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (Scheme::Http, r)
    } else {
        return Err(format!("unsupported URL scheme in `{url}`"));
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(format!("missing host in `{url}`"));
    }
    Ok((scheme, authority.to_string(), path.to_string()))
}

fn install_http(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_http_mark_handler",
        Func::from(|enabled: bool| set_has_http_handler(enabled)),
    )?;
    g.set(
        "__ride_http_fetch",
        Func::from(Async(|meta_json: String, body: JsBytes| async move {
            match do_http_fetch(&meta_json, body.0).await {
                Ok((meta, bytes)) => FetchReply(true, meta, JsBytes(bytes), String::new()),
                Err(e) => FetchReply(false, String::new(), JsBytes::default(), e),
            }
        })),
    )?;
    Ok(())
}

async fn do_http_fetch(meta_json: &str, body: Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let meta: JsFetchMeta =
        serde_json::from_str(meta_json).map_err(|e| format!("invalid fetch options: {e}"))?;
    let (scheme, authority, path_with_query) = parse_url_parts(&meta.url)?;
    let header_pairs: Vec<(String, Vec<u8>)> = meta
        .headers
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_bytes()))
        .collect();
    let headers =
        Fields::from_list(&header_pairs).map_err(|e| format!("invalid headers: {e:?}"))?;
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, crate::wasi::http::types::ErrorCode>>(|| Ok(None));
    let body_rx = if body.is_empty() {
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = trailers_tx.write(Ok(None)).await;
        }));
        None
    } else {
        let (mut body_tx, rx) = wit_stream::new::<u8>();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = body_tx.write_all(body).await;
            drop(body_tx);
            let _ = trailers_tx.write(Ok(None)).await;
        }));
        Some(rx)
    };
    let (req, _req_done) = Request::new(headers, body_rx, trailers_rx, None);
    let _ = req.set_method(&parse_method(meta.method.as_deref()));
    let _ = req.set_scheme(Some(&scheme));
    let _ = req.set_authority(Some(&authority));
    let _ = req.set_path_with_query(Some(&path_with_query));

    let resp = client::send(req)
        .await
        .map_err(|e| format!("http fetch failed: {e:?}"))?;
    let status = resp.get_status_code();
    let resp_headers: HashMap<String, String> = resp
        .get_headers()
        .copy_all()
        .into_iter()
        .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
        .collect();
    let (done_tx, done_rx) =
        wit_future::new::<Result<(), crate::wasi::http::types::ErrorCode>>(|| Ok(()));
    let (mut stream, _trailers) = crate::wasi::http::types::Response::consume_body(resp, done_rx);
    let mut out = Vec::new();
    loop {
        let (state, chunk) = stream.read(Vec::with_capacity(8192)).await;
        if out.len().saturating_add(chunk.len()) > MAX_HTTP_BODY_BYTES {
            let _ = done_tx.write(Ok(())).await;
            return Err("response body exceeded 16 MiB limit".into());
        }
        out.extend_from_slice(&chunk);
        if matches!(state, StreamResult::Dropped) {
            break;
        }
    }
    let _ = done_tx.write(Ok(())).await;
    Ok((
        json!({ "status": status, "headers": resp_headers }).to_string(),
        out,
    ))
}

pub fn safe_ui_asset_path(root: &Path, raw_path: &str) -> Option<PathBuf> {
    if raw_path.contains('\0') || raw_path.contains('\\') {
        return None;
    }
    let rel = raw_path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let mut out = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

pub fn mime_for_asset(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => "text/plain; charset=utf-8",
    }
}

pub fn serve_static_ui_asset(
    raw_path: &str,
    head_only: bool,
) -> (u16, &'static str, &'static str, Vec<u8>) {
    let Some(file_path) = safe_ui_asset_path(Path::new(UI_ASSETS_ROOT), raw_path) else {
        return (
            403,
            "text/plain; charset=utf-8",
            "no-cache",
            b"forbidden".to_vec(),
        );
    };
    match std::fs::read(&file_path) {
        Ok(bytes) => {
            let mime = mime_for_asset(&file_path);
            let cache = if file_path.extension().and_then(|s| s.to_str()) == Some("html") {
                "no-cache"
            } else {
                "public, max-age=31536000, immutable"
            };
            let body = if head_only { Vec::new() } else { bytes };
            (200, mime, cache, body)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (
            404,
            "text/plain; charset=utf-8",
            "no-cache",
            b"not found".to_vec(),
        ),
        Err(e) => (
            500,
            "text/plain; charset=utf-8",
            "no-cache",
            format!("asset error: {e}").into_bytes(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_ui_asset_path_confines_to_ui_root() {
        let root = Path::new("/assets/ui");
        assert_eq!(
            safe_ui_asset_path(root, "/"),
            Some(PathBuf::from("/assets/ui/index.html"))
        );
        assert_eq!(
            safe_ui_asset_path(root, "/app.js"),
            Some(PathBuf::from("/assets/ui/app.js"))
        );
        assert_eq!(safe_ui_asset_path(root, "/../main.js"), None);
        assert_eq!(safe_ui_asset_path(root, "/sub\\bad"), None);
        assert_eq!(safe_ui_asset_path(root, "/a\0b"), None);
    }
}
