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
use crate::ride::kernel::sys;
use crate::wasi::http::client;
use crate::wasi::http::types::{Fields, Method, Request, Scheme};
use crate::{wit_future, wit_stream};
use rusqlite::backup::Backup;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::{Value as SqliteValue, ValueRef};
use rusqlite::{Connection as SqliteConn, OpenFlags, params_from_iter};
use std::time::Duration;

const UI_ASSETS_ROOT: &str = "/assets/ui";
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

pub fn install(ctx: &Ctx<'_>) -> JsResult<()> {
    install_sqlite(ctx)?;
    install_fs(ctx)?;
    install_sys_and_process(ctx)?;
    install_http(ctx)?;
    Ok(())
}

fn json_to_sql(v: &Value) -> Result<SqliteValue, String> {
    match v {
        Value::Null => Ok(SqliteValue::Null),
        Value::Bool(b) => Ok(SqliteValue::Integer(i64::from(*b))),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(SqliteValue::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(SqliteValue::Real(f))
            } else {
                Err(format!("unsupported SQL number: {n}"))
            }
        }
        Value::String(s) => Ok(SqliteValue::Text(s.clone())),
        Value::Object(map) => {
            if let Some(b64) = map.get("$blobBase64").and_then(Value::as_str) {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| format!("invalid $blobBase64: {e}"))?;
                Ok(SqliteValue::Blob(bytes))
            } else {
                Ok(SqliteValue::Text(v.to_string()))
            }
        }
        Value::Array(_) => Ok(SqliteValue::Text(v.to_string())),
    }
}

fn clean_sqlite_path(raw: &str) -> Result<Option<PathBuf>, String> {
    clean_sqlite_path_in(Path::new("/module"), raw)
}

fn clean_sqlite_path_in(root: &Path, raw: &str) -> Result<Option<PathBuf>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("sqlite path must not be empty".into());
    }
    if trimmed == ":memory:" {
        return Ok(None);
    }
    if trimmed.contains('\0') {
        return Err("sqlite path must not contain NUL bytes".into());
    }
    let normalized = trimmed.replace('\\', "/");
    let base = if normalized.starts_with('/') {
        PathBuf::from(&normalized)
    } else {
        root.join(&normalized)
    };
    let mut out = PathBuf::new();
    for comp in base.components() {
        match comp {
            Component::RootDir => out.push(comp.as_os_str()),
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() || out.as_os_str().is_empty() {
                    return Err(format!("invalid sqlite path: {raw}"));
                }
            }
            Component::Prefix(_) => return Err(format!("invalid sqlite path: {raw}")),
        }
    }
    if !out.starts_with(root) || out == root || out.file_name().is_none() {
        return Err(format!(
            "sqlite path must stay inside {}: {raw}",
            root.display()
        ));
    }
    Ok(Some(out))
}

fn sqlite_open_local(path: Option<&Path>) -> Result<SqliteConn, String> {
    let mut conn = if let Some(path) = path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
        #[cfg(target_arch = "wasm32")]
        let conn = SqliteConn::open_with_flags_and_vfs(path, flags, "unix-none")
            .map_err(|e| e.to_string())?;
        #[cfg(not(target_arch = "wasm32"))]
        let conn = SqliteConn::open_with_flags(path, flags).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(|e| e.to_string())?;
        conn
    } else {
        let conn = SqliteConn::open_in_memory().map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;")
            .map_err(|e| e.to_string())?;
        conn
    };
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn sqlite_exec_one(conn: &SqliteConn, sql: &str, params: &[SqliteValue]) -> Result<Value, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let cols = stmt.column_count();
    if cols == 0 {
        let affected = stmt
            .execute(params_from_iter(params.iter()))
            .map_err(|e| e.to_string())?;
        return Ok(json!({ "rowsAffected": affected, "rows": [] }));
    }
    let mut cursor = stmt
        .query(params_from_iter(params.iter()))
        .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    while let Some(row) = cursor.next().map_err(|e| e.to_string())? {
        let mut vals = Vec::with_capacity(cols);
        for i in 0..cols {
            let v = match row.get_ref(i).map_err(|e| e.to_string())? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(f) => json!(f),
                ValueRef::Text(b) => json!(String::from_utf8_lossy(b)),
                ValueRef::Blob(b) => json!({
                    "$blobBase64": base64::engine::general_purpose::STANDARD.encode(b)
                }),
            };
            vals.push(v);
        }
        rows.push(Value::Array(vals));
    }
    Ok(json!({ "rowsAffected": 0, "rows": rows }))
}

fn sqlite_run_tx(
    conn: &mut SqliteConn,
    stmts: &[(String, Vec<SqliteValue>)],
) -> Result<Vec<Value>, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(stmts.len());
    for (sql, params) in stmts {
        out.push(sqlite_exec_one(&tx, sql, params)?);
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(out)
}

fn sqlite_backup_to(conn: &SqliteConn, dest_path: &Path) -> Result<(), String> {
    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut os = dest_path.as_os_str().to_os_string();
        os.push(suffix);
        let candidate = PathBuf::from(os);
        if candidate.exists() {
            std::fs::remove_file(&candidate)
                .map_err(|e| format!("{}: {e}", candidate.display()))?;
        }
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    #[cfg(target_arch = "wasm32")]
    let mut dst = SqliteConn::open_with_flags_and_vfs(dest_path, flags, "unix-none")
        .map_err(|e| e.to_string())?;
    #[cfg(not(target_arch = "wasm32"))]
    let mut dst = SqliteConn::open_with_flags(dest_path, flags).map_err(|e| e.to_string())?;
    dst.execute_batch("PRAGMA locking_mode = EXCLUSIVE; PRAGMA temp_store = MEMORY;")
        .map_err(|e| e.to_string())?;
    let backup = Backup::new(conn, &mut dst).map_err(|e| e.to_string())?;
    backup
        .run_to_completion(256, Duration::ZERO, None)
        .map_err(|e| e.to_string())?;
    drop(backup);
    dst.execute_batch("PRAGMA journal_mode = DELETE;")
        .map_err(|e| e.to_string())
}

fn open_sqlite_handle(raw: &str) -> Result<u64, String> {
    open_sqlite_handle_in(Path::new("/module"), raw)
}

fn open_sqlite_handle_in(root: &Path, raw: &str) -> Result<u64, String> {
    let path = clean_sqlite_path_in(root, raw)?;
    if let Some(ref p) = path
        && with_slab(|s| s.sqlite_path_in_use(p))
    {
        return Err(format!("sqlite database already open: {}", p.display()));
    }
    let conn = sqlite_open_local(path.as_deref())?;
    Ok(with_slab(|s| {
        let id = s.alloc();
        s.sqlite_conns
            .insert(id, crate::handles::SqliteHandle { conn, path });
        id
    }))
}

fn parse_tx_stmts(stmts_json: &str) -> Result<Vec<(String, Vec<SqliteValue>)>, String> {
    let raw: Vec<Value> =
        serde_json::from_str(stmts_json).map_err(|e| format!("invalid tx stmts: {e}"))?;
    let mut stmts = Vec::with_capacity(raw.len());
    for item in raw {
        let sql = item
            .get("sql")
            .and_then(Value::as_str)
            .ok_or("transaction statement missing `sql`")?;
        let params: Vec<SqliteValue> = item
            .get("params")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(json_to_sql)
            .collect::<Result<_, _>>()?;
        stmts.push((sql.to_string(), params));
    }
    Ok(stmts)
}

fn install_sqlite(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_sqlite_open",
        Func::from(|path: String| -> JsonReply {
            match open_sqlite_handle(&path) {
                Ok(id) => ok_json(json!(id)),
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
            let converted: Vec<SqliteValue> = match params.iter().map(json_to_sql).collect() {
                Ok(v) => v,
                Err(e) => return err_json(e),
            };
            with_slab(|s| match s.sqlite_conns.get(&id) {
                Some(h) => match sqlite_exec_one(&h.conn, &sql, &converted) {
                    Ok(res) => ok_json(res),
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
                Some(h) => match h.conn.execute_batch(&sql) {
                    Ok(()) => ok_json(Value::Null),
                    Err(e) => err_json(e.to_string()),
                },
                None => err_json("sqlite connection closed"),
            })
        }),
    )?;
    g.set(
        "__ride_sqlite_transaction",
        Func::from(|id: u64, stmts_json: String| -> JsonReply {
            let stmts = match parse_tx_stmts(&stmts_json) {
                Ok(v) => v,
                Err(e) => return err_json(e),
            };
            with_slab(|s| match s.sqlite_conns.get_mut(&id) {
                Some(h) => match sqlite_run_tx(&mut h.conn, &stmts) {
                    Ok(out) => ok_json(Value::Array(out)),
                    Err(e) => err_json(e),
                },
                None => err_json("sqlite connection closed"),
            })
        }),
    )?;
    g.set(
        "__ride_sqlite_backup_to",
        Func::from(|id: u64, dest: String| -> JsonReply {
            let dest_path = match clean_sqlite_path(&dest) {
                Ok(Some(p)) => p,
                Ok(None) => return err_json("sqlite backup destination cannot be :memory:"),
                Err(e) => return err_json(e),
            };
            with_slab(|s| {
                if s.sqlite_path_in_use(&dest_path) {
                    return err_json(format!(
                        "sqlite backup destination is currently open: {}",
                        dest_path.display()
                    ));
                }
                match s.sqlite_conns.get(&id) {
                    Some(h) => match sqlite_backup_to(&h.conn, &dest_path) {
                        Ok(()) => ok_json(Value::Null),
                        Err(e) => err_json(e),
                    },
                    None => err_json("sqlite connection closed"),
                }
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
        "__ride_sys_info",
        Func::from(|| -> String {
            let info = sys::info();
            let role = match info.role {
                sys::NodeRole::Central => "central",
                sys::NodeRole::Peer => "peer",
            };
            json!({
                "role": role,
                "homeDir": info.home_dir,
                "userHome": info.user_home,
                "assetsDir": info.assets_dir,
                "os": info.os,
                "arch": info.arch,
                "machineCode": info.machine_code,
                "connectId": info.connect_id,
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
    serve_static_ui_asset_from(Path::new(UI_ASSETS_ROOT), raw_path, head_only)
}

pub fn serve_static_ui_asset_from(
    root: &Path,
    raw_path: &str,
    head_only: bool,
) -> (u16, &'static str, &'static str, Vec<u8>) {
    let Some(file_path) = safe_ui_asset_path(root, raw_path) else {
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
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let rel_path = raw_path.trim_start_matches('/');
            let ext = Path::new(rel_path)
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase);
            let is_spa_route = rel_path != "api"
                && !rel_path.starts_with("api/")
                && !rel_path.starts_with("assets/")
                && !matches!(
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
                );
            if is_spa_route {
                match std::fs::read(root.join("index.html")) {
                    Ok(html) => {
                        let body = if head_only { Vec::new() } else { html };
                        return (200, "text/html; charset=utf-8", "no-cache", body);
                    }
                    Err(index_err) if index_err.kind() == ErrorKind::NotFound => {}
                    Err(index_err) => {
                        return (
                            500,
                            "text/plain; charset=utf-8",
                            "no-cache",
                            format!("asset error: {index_err}").into_bytes(),
                        );
                    }
                }
            }
            (
                404,
                "text/plain; charset=utf-8",
                "no-cache",
                b"not found".to_vec(),
            )
        }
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

    #[test]
    fn serve_static_ui_asset_falls_back_to_index_for_spa_routes_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), b"<html>spa</html>").expect("write index");

        let (status, mime, cache, body) =
            serve_static_ui_asset_from(dir.path(), "/orders/42", false);
        assert_eq!(status, 200);
        assert_eq!(mime, "text/html; charset=utf-8");
        assert_eq!(cache, "no-cache");
        assert_eq!(body, b"<html>spa</html>");

        let (head_status, _, _, head_body) =
            serve_static_ui_asset_from(dir.path(), "/orders/42", true);
        assert_eq!(head_status, 200);
        assert!(head_body.is_empty());

        let (dotted_status, _, _, dotted_body) =
            serve_static_ui_asset_from(dir.path(), "/users/alice.smith", false);
        assert_eq!(dotted_status, 200);
        assert_eq!(dotted_body, b"<html>spa</html>");

        let (asset_status, _, _, _) = serve_static_ui_asset_from(dir.path(), "/missing.js", false);
        assert_eq!(asset_status, 404);

        let (assets_dir_status, _, _, _) =
            serve_static_ui_asset_from(dir.path(), "/assets/missing", false);
        assert_eq!(assets_dir_status, 404);

        let (api_root_status, _, _, _) = serve_static_ui_asset_from(dir.path(), "/api", false);
        assert_eq!(api_root_status, 404);

        let (api_status, _, _, _) = serve_static_ui_asset_from(dir.path(), "/api/missing", false);
        assert_eq!(api_status, 404);

        std::fs::remove_file(dir.path().join("index.html")).expect("remove index file");
        std::fs::create_dir(dir.path().join("index.html")).expect("create index dir");
        let (err_status, _, _, _) = serve_static_ui_asset_from(dir.path(), "/orders/42", false);
        assert_eq!(err_status, 500);
    }

    #[test]
    fn clean_sqlite_path_normalizes_equivalent_paths_and_confines_to_module() {
        assert_eq!(clean_sqlite_path(":memory:").unwrap(), None);
        let expected = Some(PathBuf::from("/module/app.db"));
        assert_eq!(clean_sqlite_path("app.db").unwrap(), expected);
        assert_eq!(clean_sqlite_path("/module/app.db").unwrap(), expected);
        assert_eq!(clean_sqlite_path("./sub/../app.db").unwrap(), expected);
        assert_eq!(
            clean_sqlite_path("/module/./sub/../app.db").unwrap(),
            expected
        );
        assert!(clean_sqlite_path("").is_err());
        assert!(clean_sqlite_path("/module").is_err());
        assert!(clean_sqlite_path("/").is_err());
        assert!(clean_sqlite_path("/../../etc/passwd").is_err());
        assert!(clean_sqlite_path("../escape.db").is_err());
        assert!(clean_sqlite_path("/host/escape.db").is_err());
        assert!(clean_sqlite_path("/module/../host/escape.db").is_err());
    }

    #[test]
    fn open_sqlite_handle_blocks_same_path_reentry_attach_and_cleans_backup_sidecars() {
        crate::handles::reset_slab();
        let dir = tempfile::tempdir().unwrap();

        let id1 = open_sqlite_handle_in(dir.path(), "demo.db").expect("first open succeeds");
        let err = open_sqlite_handle_in(dir.path(), "./sub/../demo.db")
            .expect_err("aliased duplicate open must fail");
        assert!(err.contains("already open"), "{err}");

        // Multiple in-memory connections remain allowed.
        let mem1 = open_sqlite_handle_in(dir.path(), ":memory:").expect("first :memory:");
        let mem2 = open_sqlite_handle_in(dir.path(), ":memory:").expect("second :memory:");
        assert_ne!(mem1, mem2);

        // ATTACH DATABASE must be denied by the rusqlite authorizer.
        let other_path = dir.path().join("other.db");
        with_slab(|s| {
            let h = s.sqlite_conns.get(&id1).unwrap();
            let attach_err = h
                .conn
                .execute_batch(&format!(
                    "ATTACH DATABASE '{}' AS dup;",
                    other_path.display()
                ))
                .expect_err("ATTACH DATABASE must be denied");
            assert!(
                attach_err.to_string().contains("not authorized"),
                "unexpected attach error: {attach_err}"
            );
        });

        // Backup to a path with stale -wal/-shm sidecars succeeds and leaves a clean DELETE-mode DB.
        let backup_path = dir.path().join("backup.db");
        std::fs::write(&backup_path, b"stale-db").unwrap();
        std::fs::write(dir.path().join("backup.db-wal"), b"stale-wal").unwrap();
        std::fs::write(dir.path().join("backup.db-shm"), b"stale-shm").unwrap();
        with_slab(|s| {
            let h = s.sqlite_conns.get(&id1).unwrap();
            h.conn
                .execute_batch("CREATE TABLE t(v TEXT); INSERT INTO t VALUES ('ok');")
                .unwrap();
            sqlite_backup_to(&h.conn, &backup_path).unwrap();
        });
        assert!(backup_path.is_file());
        assert!(!dir.path().join("backup.db-wal").exists());
        assert!(!dir.path().join("backup.db-shm").exists());

        // Closing frees the path for re-opening.
        assert!(crate::handles::close_handle(id1));
        let id2 =
            open_sqlite_handle_in(dir.path(), "./sub/../demo.db").expect("reopen after close");
        assert!(crate::handles::close_handle(id2));
        crate::handles::reset_slab();
    }
}
