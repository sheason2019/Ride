//! Complete Wasm daemon server (`StdComponent`) executing inside `ride-kernel`.
//!
//! Hosts the workspace (`Ride`), `Machines`, and `OwnClient`
//! behind the strongly-typed `workspace`, `WASI HTTP handler`, and `ws-listener`
//! WIT exports.

//! Serving gateway: `ride:std/workspace` with the kernel HTTP/WebSocket gateways.

pub mod agents;
pub mod bundles;
pub mod media;
pub mod prompts;
pub mod response;
pub mod tools;

pub use crate::platform::config::{DaemonConfig, WorkspaceOpenInit};

use crate::exports::ride::kernel::ws_listener;
use crate::exports::ride::std::workspace_open::{self, WorkspaceOpenContext};
use crate::exports::wasi::http::handler;
use crate::machine::dispatch::{self, Attachment, Machines, serve_own_client};
use crate::ride::kernel::ws;
use crate::server::response::{ServeError, ServerResponse};
use crate::wasi::http::types::{ErrorCode, Fields, Method, Request, Response};
use crate::workspace::Ride;
use crate::{BusError, StdComponent};
use futures::StreamExt;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct HostedDaemonState {
    workspace: Arc<Ride>,
    machines: Machines,
    own_client: Option<Attachment>,
}

impl Drop for HostedDaemonState {
    fn drop(&mut self) {
        drop(self.own_client.take());
    }
}

static STATE: LazyLock<RwLock<Option<Arc<HostedDaemonState>>>> =
    LazyLock::new(|| RwLock::new(None));

static WS_INBOUND: LazyLock<Mutex<HashMap<String, UnboundedSender<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn daemon_state() -> Result<Arc<HostedDaemonState>, BusError> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| BusError::new("unavailable", "workspace not opened").with_status(503))
}

pub async fn open_workspace(ctx: &WorkspaceOpenContext) -> Result<(), BusError> {
    let config =
        serde_json::from_str(&ctx.config_json).map_err(|err| BusError::invalid(err.to_string()))?;
    open_workspace_inner(WorkspaceOpenInit {
        config,
        bundle_host_dir: std::path::PathBuf::from(&ctx.bundle_host_dir),
        machine_code: ctx.machine_code.clone(),
        host_os: ctx.host_os.clone(),
        host_arch: ctx.host_arch.clone(),
    })
    .await
}

struct HttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn handle_http(req: HttpRequest) -> Result<HttpResponse, BusError> {
    if req.method == "POST"
        && let Some(task_id) = req.path.strip_prefix("/api/exec/")
    {
        let state = daemon_state()?;
        let mut start = 0usize;
        for (at, byte) in req.body.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            let line = &req.body[start..=at];
            start = at + 1;
            match dispatch::server::exec_line(&state.machines, task_id, line) {
                Ok((true, body)) => {
                    return Ok(HttpResponse {
                        status: 200,
                        headers: vec![("content-type".into(), "application/json".into())],
                        body,
                    });
                }
                Ok((false, _)) => {}
                Err(err) => return exec_error(err),
            }
        }
        match dispatch::server::exec_eof(&state.machines, task_id, &req.body[start..]) {
            Ok(body) => {
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body,
                });
            }
            Err(err) => return exec_error(err),
        }
    }
    let resp = dispatch_http(&req).await;
    Ok(HttpResponse {
        status: resp.status,
        headers: resp.headers,
        body: resp.body,
    })
}

fn exec_error(err: String) -> Result<HttpResponse, BusError> {
    let status = err
        .strip_prefix("404:")
        .and_then(|body| {
            Some(HttpResponse {
                status: 404,
                headers: vec![("content-type".into(), "application/json".into())],
                body: body.as_bytes().to_vec(),
            })
        })
        .unwrap_or(HttpResponse {
            status: 500,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: err.into_bytes(),
        });
    Ok(status)
}

pub async fn serve_ws(conn: ws_listener::WsConnection) -> Result<(), BusError> {
    let state = daemon_state()?;

    let (in_tx, in_rx) = unbounded_channel::<String>();
    let conn_id = conn.conn_id.clone();

    let mut text_stream = match conn.path.as_str() {
        "/api/models/events" => agents::ws_models(state.workspace.clone()),
        "/api/agents/events" => agents::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "/api/dispatch" => {
            dispatch::server::ws_dispatch(&state.machines, &conn.headers, &conn.query)?
        }
        other => {
            if let Some(rest) = other.strip_prefix("/api/agents/")
                && let Some(id) = rest.strip_suffix("/events")
                && !id.contains('/')
            {
                prompts::ws_stream(
                    state.workspace.clone(),
                    percent_decode(id),
                    &conn.query,
                    in_rx,
                )
                .await
                .map_err(ServeError::into_ws_error)?
            } else {
                return Err(BusError::not_found("not found"));
            }
        }
    };

    WS_INBOUND
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(conn_id.clone(), in_tx);

    crate::platform::rt::spawn(async move {
        while let Some(text) = text_stream.next().await {
            if ws::send(conn_id.clone(), text).await.is_err() {
                break;
            }
            if !WS_INBOUND
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&conn_id)
            {
                break;
            }
        }
        WS_INBOUND
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&conn_id);
    });
    Ok(())
}

pub fn ws_inbound(conn_id: String, text: String) -> Result<(), BusError> {
    if let Some(tx) = WS_INBOUND
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conn_id)
        .cloned()
    {
        let _ = tx.send(text);
    }
    Ok(())
}

pub fn ws_close(conn_id: String) -> Result<(), BusError> {
    WS_INBOUND
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&conn_id);
    Ok(())
}

fn method_name(method: Method) -> String {
    match method {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Delete => "DELETE",
        Method::Patch => "PATCH",
        Method::Head => "HEAD",
        Method::Options => "OPTIONS",
        Method::Connect => "CONNECT",
        Method::Trace => "TRACE",
        Method::Other(other) => return other,
    }
    .to_string()
}

async fn read_request_body(mut body: wit_bindgen::StreamReader<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let (result, chunk) = body.read(Vec::with_capacity(16384)).await;
        out.extend_from_slice(&chunk);
        if matches!(result, wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    out
}

async fn stream_exec_body(
    machines: &Machines,
    task_id: &str,
    body: &mut wit_bindgen::StreamReader<u8>,
) -> HttpResponse {
    let mut buffer = Vec::new();
    loop {
        let (result, chunk) = body.read(Vec::with_capacity(16384)).await;
        buffer.extend_from_slice(&chunk);
        while let Some(newline) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=newline).collect();
            match dispatch::server::exec_line(machines, task_id, &line) {
                Ok((true, body)) => {
                    return HttpResponse {
                        status: 200,
                        headers: vec![("content-type".into(), "application/json".into())],
                        body,
                    };
                }
                Ok((false, _)) => {}
                Err(err) => return exec_error_response(err),
            }
        }
        if matches!(result, wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    match dispatch::server::exec_eof(machines, task_id, &buffer) {
        Ok(body) => HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body,
        },
        Err(err) => exec_error_response(err),
    }
}

fn exec_error_response(err: String) -> HttpResponse {
    match err.strip_prefix("404:") {
        Some(body) => HttpResponse {
            status: 404,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
        },
        None => HttpResponse {
            status: 500,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: err.into_bytes(),
        },
    }
}

async fn respond(resp: HttpResponse) -> Result<Response, ErrorCode> {
    let entries: Vec<(String, Vec<u8>)> = resp
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), value.as_bytes().to_vec()))
        .collect();
    let fields = Fields::from_list(&entries).map_err(|_| ErrorCode::InternalError(None))?;
    let (mut body_tx, body_rx) = crate::wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) =
        crate::wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (response, _transmitted) = Response::new(fields, Some(body_rx), trailers_rx);
    response
        .set_status_code(resp.status)
        .map_err(|_| ErrorCode::InternalError(None))?;
    crate::platform::rt::spawn(async move {
        let _ = body_tx.write_all(resp.body).await;
        drop(body_tx);
        let _ = trailers_tx.write(Ok(None)).await;
    });
    Ok(response)
}

async fn open_workspace_inner(init: WorkspaceOpenInit) -> Result<(), BusError> {
    dispatch::set_host_identity(init.machine_code.clone(), init.host_os, init.host_arch);
    crate::platform::fs::set_bundle_host_dir(init.bundle_host_dir.clone());
    crate::platform::config::set_config_home(init.config.home.clone());
    let root = std::path::PathBuf::from(crate::platform::fs::BUNDLE_ROOT);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

    let machines = Machines::default();
    let workspace = Ride::open(&root, init.config.config, |ride| {
        tools::offered(ride, machines.clone())
    })
    .await
    .map_err(|e| e.to_string())?;

    let own_id = dispatch::draw_connect_id();
    let own_client = serve_own_client(
        &machines,
        &own_id,
        &init.machine_code,
        &init.bundle_host_dir.display().to_string(),
    );

    prompts::serve_inboxes(workspace.clone());

    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(HostedDaemonState {
        workspace,
        machines,
        own_client: Some(own_client),
    }));
    Ok(())
}

async fn dispatch_http(req: &HttpRequest) -> ServerResponse {
    let body = req.body.clone();
    let state = match daemon_state() {
        Ok(s) => s,
        Err(msg) => return ServerResponse::text(503, msg.message),
    };

    let path = req.path.as_str();
    let method = req.method.as_str();
    let ws = &state.workspace;

    let result: Result<ServerResponse, ServeError> = match (method, path) {
        ("GET", "/api/config") => Ok(agents::handle_get_config(ws)),
        ("PUT", "/api/config") => agents::handle_put_config(ws, &body).await,
        ("PATCH", "/api/config") => agents::handle_patch_config(ws, &body).await,
        ("POST", "/api/config/reload") => agents::handle_reload(ws).await,
        ("POST", "/api/agents") => agents::handle_create(ws, &body).await,
        ("POST", "/api/bundles/import") => bundles::handle_import_bundle(ws, body).await,
        _ => {
            if let Some(rest) = path.strip_prefix("/api/agents/") {
                if let Some(id) = rest.strip_suffix("/self")
                    && method == "GET"
                {
                    agents::handle_self_state(ws, &percent_decode(id)).await
                } else if let Some(id) = rest.strip_suffix("/export")
                    && method == "GET"
                {
                    bundles::handle_export_agent(ws, &percent_decode(id)).await
                } else if !rest.contains('/') {
                    let id = percent_decode(rest);
                    match method {
                        "GET" => agents::handle_get_agent(ws, &id).await,
                        "DELETE" => agents::handle_delete_agent(ws, &id).await,
                        _ => return ServerResponse::text(405, "method not allowed"),
                    }
                } else {
                    return ServerResponse::text(404, "not found");
                }
            } else if let Some(rest) = path.strip_prefix("/api/media/")
                && let Some((ctx_enc, rel_enc)) = rest.split_once('/')
            {
                let ctx = percent_decode(ctx_enc);
                let rel = decode_media_path(rel_enc);
                match method {
                    "GET" => Ok(media::handle_get_media(ws, &ctx, &rel, &req.headers).await),
                    "POST" => media::handle_post_media(ws, &ctx, &rel, &body).await,
                    _ => return ServerResponse::text(405, "method not allowed"),
                }
            } else {
                return ServerResponse::text(404, "not found");
            }
        }
    };

    match result {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_media_path(path: &str) -> String {
    path.split('/')
        .map(percent_decode)
        .collect::<Vec<_>>()
        .join("/")
}

impl workspace_open::Guest for StdComponent {
    async fn handle(ctx: WorkspaceOpenContext) -> Result<WorkspaceOpenContext, BusError> {
        crate::platform::rt::ensure_pump_started();
        crate::server::open_workspace(&ctx).await?;
        Ok(ctx)
    }
}

macro_rules! server_handle {
    ($module:ident, $context:ty, $core:ident) => {
        impl crate::exports::ride::std::$module::Guest for StdComponent {
            async fn handle(ctx: $context) -> Result<$context, BusError> {
                crate::onion::$core(ctx).await
            }
        }
    };
}

server_handle!(
    turn_prepare,
    crate::ride::std::context::TurnPrepareContext,
    core_turn_prepare
);
server_handle!(
    provider_request,
    crate::ride::std::context::ProviderRequestContext,
    core_provider_request
);
server_handle!(
    tool_catalog,
    crate::ride::std::context::ToolCatalogContext,
    core_tool_catalog
);
server_handle!(
    tool_execute,
    crate::ride::std::context::ToolExecuteContext,
    core_tool_execute
);
server_handle!(
    prompt_ingest,
    crate::ride::std::context::PromptIngestContext,
    core_prompt_ingest
);

impl handler::Guest for StdComponent {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        crate::platform::rt::ensure_pump_started();
        let method = method_name(request.get_method());
        let path_with_query = request.get_path_with_query().unwrap_or_default();
        let path = path_with_query
            .split_once('?')
            .map(|(path, _)| path.to_string())
            .unwrap_or(path_with_query);
        let headers = request
            .get_headers()
            .copy_all()
            .into_iter()
            .map(|(name, value)| (name, String::from_utf8_lossy(&value).into_owned()))
            .collect();
        let (res_tx, res_rx) = crate::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
        let (mut body_rx, trailers) = Request::consume_body(request, res_rx);
        if method == "POST"
            && let Some(task_id) = path.strip_prefix("/api/exec/")
        {
            let resp = match daemon_state() {
                Ok(state) => stream_exec_body(&state.machines, task_id, &mut body_rx).await,
                Err(err) => HttpResponse {
                    status: 503,
                    headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
                    body: err.message.into_bytes(),
                },
            };
            drop(body_rx);
            let _ = res_tx.write(Ok(())).await;
            drop(trailers);
            return respond(resp).await;
        }
        let body = read_request_body(body_rx).await;
        let _ = res_tx.write(Ok(())).await;
        drop(trailers);
        let resp = handle_http(HttpRequest {
            method,
            path,
            headers,
            body,
        })
        .await
        .map_err(|err| ErrorCode::InternalError(Some(err.message)))?;
        respond(resp).await
    }
}

impl ws_listener::Guest for StdComponent {
    async fn on_open(conn: ws_listener::WsConnection) -> Result<(), BusError> {
        crate::platform::rt::ensure_pump_started();
        match serve_ws(conn).await {
            Ok(()) => Ok(()),
            Err(err) if err.code == "unavailable" => Ok(()),
            Err(err) => Err(err),
        }
    }

    async fn on_message(conn_id: String, text: String) -> Result<(), BusError> {
        if crate::client::session::deliver_ws(&conn_id, text.clone()) {
            return Ok(());
        }
        ws_inbound(conn_id, text)
    }

    async fn on_close(conn_id: String, reason: Option<String>) {
        crate::client::session::close_ws(&conn_id, reason);
        let _ = ws_close(conn_id);
    }
}
