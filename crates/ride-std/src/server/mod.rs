//! Complete Wasm daemon server (`StdComponent`) executing inside `ride-kernel`.
//!
//! Hosts the workspace (`Ride`), `Machines`, `OwnClient`, and `ResourceHub`
//! behind the strongly-typed `workspace`, `http-gateway`, and `ws-gateway`
//! WIT exports.

//! Serving gateway: `ride:kernel/{workspace,http-gateway,ws-gateway}`.

pub mod agents;
pub mod bundles;
pub mod health;
pub mod media;
pub mod prompts;
pub mod response;
pub mod tools;

pub use crate::platform::config::{DaemonConfig, WorkspaceOpenInit};

use crate::exports::ride::kernel::http_gateway::{self, ExecStep, HttpRequest, HttpResponse};
use crate::exports::ride::kernel::workspace::{self, WorkspaceInit};
use crate::exports::ride::kernel::ws_gateway::{self, WsOpen};
use crate::machine::dispatch::{self, Attachment, Machines, serve_own_client};
use crate::server::health::ResourceHub;
use crate::server::response::{ServeError, ServerResponse};
use crate::workspace::Ride;
use crate::{BusError, StdComponent, wit_stream};
use futures::StreamExt;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct HostedDaemonState {
    workspace: Arc<Ride>,
    machines: Machines,
    health: Arc<ResourceHub>,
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

pub async fn open_workspace(init: WorkspaceInit) -> Result<(), BusError> {
    let config = serde_json::from_str(&init.config_json)
        .map_err(|err| BusError::invalid(err.to_string()))?;
    open_workspace_inner(WorkspaceOpenInit {
        config,
        bundle_host_dir: std::path::PathBuf::from(init.bundle_host_dir),
        machine_code: init.machine_code,
        host_os: init.host_os,
        host_arch: init.host_arch,
    })
    .await
}

pub async fn handle_http(req: HttpRequest) -> Result<HttpResponse, BusError> {
    let resp = dispatch_http(&req).await;
    Ok(HttpResponse {
        status: resp.status,
        headers: resp.headers,
        body: resp.body,
    })
}

pub fn exec_line(task_id: String, line: Vec<u8>) -> Result<ExecStep, BusError> {
    let state = daemon_state()?;
    let (done, body) = dispatch::server::exec_line(&state.machines, &task_id, &line)?;
    Ok(ExecStep { done, body })
}

pub fn exec_eof(task_id: String, rest: Vec<u8>) -> Result<Vec<u8>, BusError> {
    let state = daemon_state()?;
    dispatch::server::exec_eof(&state.machines, &task_id, &rest)
        .map_err(|err| BusError::invalid(err))
}

pub async fn open_ws(
    req: WsOpen,
) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
    let state = daemon_state()?;

    let (in_tx, in_rx) = unbounded_channel::<String>();
    let conn_id = req.conn_id.clone();

    let mut text_stream = match req.path.as_str() {
        "/api/models/events" => agents::ws_models(state.workspace.clone()),
        "/api/agents/events" => agents::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "/api/health/events" => crate::server::health::ws_events(&state.health),
        "/api/dispatch" => {
            dispatch::server::ws_dispatch(&state.machines, &req.headers, &req.query)?
        }
        other => {
            if let Some(rest) = other.strip_prefix("/api/agents/")
                && let Some(id) = rest.strip_suffix("/events")
                && !id.contains('/')
            {
                prompts::ws_stream(
                    state.workspace.clone(),
                    percent_decode(id),
                    &req.query,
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

    let (mut writer, reader) = wit_stream::new::<Result<String, BusError>>();
    crate::platform::rt::spawn(async move {
        let mut closed_probe = WS_INBOUND
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&conn_id);
        while closed_probe {
            let Some(text) = text_stream.next().await else {
                break;
            };
            if writer.write_one(Ok(text)).await.is_some() {
                break;
            }
            closed_probe = WS_INBOUND
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&conn_id);
        }
        WS_INBOUND
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&conn_id);
    });
    Ok(reader)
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

async fn open_workspace_inner(init: WorkspaceOpenInit) -> Result<(), BusError> {
    dispatch::set_host_identity(init.machine_code.clone(), init.host_os, init.host_arch);
    crate::platform::fs::set_bundle_host_dir(init.bundle_host_dir.clone());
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
    let health = ResourceHub::new();

    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(HostedDaemonState {
        workspace,
        machines,
        health,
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

impl workspace::Guest for StdComponent {
    async fn open(init: WorkspaceInit) -> Result<(), BusError> {
        crate::server::open_workspace(init).await
    }
}

impl http_gateway::Guest for StdComponent {
    async fn handle(req: HttpRequest) -> Result<HttpResponse, BusError> {
        crate::server::handle_http(req).await
    }

    async fn exec_line(task_id: String, line: Vec<u8>) -> Result<ExecStep, BusError> {
        crate::server::exec_line(task_id, line)
    }

    async fn exec_eof(task_id: String, rest: Vec<u8>) -> Result<Vec<u8>, BusError> {
        crate::server::exec_eof(task_id, rest)
    }
}

impl ws_gateway::Guest for StdComponent {
    async fn open(
        req: WsOpen,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        crate::server::open_ws(req).await
    }

    async fn inbound(conn_id: String, text: String) -> Result<(), BusError> {
        crate::server::ws_inbound(conn_id, text)
    }

    async fn close(conn_id: String) -> Result<(), BusError> {
        crate::server::ws_close(conn_id)
    }
}
