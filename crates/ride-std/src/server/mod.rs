//! Complete Wasm daemon server (`StdComponent`) executing inside `ride-kernel`.
//!
//! Hosts the workspace (`Ride`), `Machines`, and `OwnClient`
//! behind the strongly-typed `workspace` and `WASI HTTP handler` WIT exports,
//! with stream traffic carried over `ride-connections` channels.

//! Serving gateway: `ride:std/workspace` with the kernel HTTP/WebSocket gateways.

pub mod agents;
pub mod bundles;
pub mod media;
pub mod prompts;
pub mod response;
pub mod tools;

pub use crate::platform::config::{DaemonConfig, WorkspaceOpenInit};

use crate::exports::ride::std::workspace_open::{self, WorkspaceOpenContext};
use crate::machine::dispatch::{self, Attachment, Machines, serve_own_client};
use crate::server::response::{ServeError, ServerResponse};
use crate::workspace::Ride;
use crate::{BusError, StdComponent};
use futures::StreamExt;
use futures::stream::BoxStream;
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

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

pub async fn serve_ws(
    channel: &str,
    source: &str,
    value: &str,
    in_rx: UnboundedReceiver<String>,
) -> Result<BoxStream<'static, String>, BusError> {
    let state = daemon_state()?;

    let text_stream = match channel {
        "models" => agents::ws_models(state.workspace.clone()),
        "agents" => agents::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "dispatch" => {
            let connect_id = source.rsplit('@').next().unwrap_or(source);
            dispatch::server::ws_dispatch(&state.machines, connect_id, value)?
        }
        "agent-events" => {
            let parsed: serde_json::Value = serde_json::from_str(value)
                .map_err(|err| BusError::new("bad_request", err.to_string()))?;
            let id = parsed
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| BusError::new("bad_request", "agent-events needs an id"))?;
            let query = parsed
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            prompts::ws_stream(state.workspace.clone(), id.to_string(), query, in_rx)
                .await
                .map_err(ServeError::into_ws_error)?
        }
        _ => return Err(BusError::not_found("not found")),
    };
    Ok(text_stream)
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

    let own_id = dispatch::connect_id();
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
    crate::platform::rt::spawn(serve_channels());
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

/// Listen on every declared channel and fan each peer (`source`) out to its
/// own served stream, emitting that stream's frames back to the peer.
async fn serve_channels() {
    for channel in ["models", "agents", "dispatch", "agent-events"] {
        crate::platform::rt::spawn(async move {
            pump_channel(channel).await;
        });
    }
    crate::platform::rt::spawn(pump_rpc());
}

/// Request/response over the `rpc` channel: each frame is routed through the
/// same business handlers the HTTP gateway used, and the answer is emitted
/// back to the calling peer.
async fn pump_rpc() {
    use crate::platform::wire::{RPC_CHANNEL, RpcRequest, RpcResponse, decode_bytes, encode_bytes};
    let Ok(mut incoming) =
        crate::ride::kernel::ride_connections::listen(RPC_CHANNEL.to_string()).await
    else {
        return;
    };
    while let Some(msg) = incoming.next().await {
        let source = msg.source.clone();
        let Ok(request) = serde_json::from_str::<RpcRequest>(&msg.value) else {
            continue;
        };
        crate::platform::rt::spawn(async move {
            let req = HttpRequest {
                method: request.method,
                path: request.path,
                headers: request.headers,
                body: decode_bytes(&request.body).unwrap_or_default(),
            };
            let resp = match handle_http(req).await {
                Ok(resp) => resp,
                Err(err) => HttpResponse {
                    status: 500,
                    headers: vec![],
                    body: err.message.into_bytes(),
                },
            };
            let frame = RpcResponse {
                id: request.id,
                status: resp.status,
                headers: resp.headers,
                body: encode_bytes(&resp.body),
            };
            if let Ok(text) = serde_json::to_string(&frame) {
                let _ = crate::ride::kernel::ride_connections::emit(
                    RPC_CHANNEL.to_string(),
                    Some(source),
                    text,
                )
                .await;
            }
        });
    }
}

async fn pump_channel(channel: &'static str) {
    let Ok(mut incoming) = crate::ride::kernel::ride_connections::listen(channel.to_string()).await
    else {
        return;
    };
    let mut links: std::collections::HashMap<
        String,
        (tokio::sync::mpsc::UnboundedSender<String>, Option<String>),
    > = std::collections::HashMap::new();
    while let Some(msg) = incoming.next().await {
        let source = msg.source.clone();
        let parsed = serde_json::from_str::<serde_json::Value>(&msg.value).ok();
        // A frame with a `type` is a write for the stream already serving this
        // peer; it never opens a stream of its own.
        let is_write = parsed
            .as_ref()
            .is_some_and(|value| value.get("type").is_some());
        if is_write {
            if let Some((tx, _)) = links.get(&source) {
                let _ = tx.send(msg.value);
            }
            continue;
        }
        let agent_id = parsed
            .as_ref()
            .and_then(|value| value.get("id"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        // The same peer re-subscribing to the same agent keeps the stream it
        // already holds; only a different agent opens a new one (a client
        // moving between agents reuses its connection uid).
        if let Some((tx, held)) = links.get(&source)
            && *held == agent_id
        {
            let _ = tx.send(msg.value);
            continue;
        }
        let (in_tx, in_rx) = unbounded_channel();
        links.insert(source.clone(), (in_tx, agent_id));
        let peer = source.clone();
        let subscribe = msg.value;
        crate::platform::rt::spawn(async move {
            let mut text_stream = match serve_ws(channel, &peer, &subscribe, in_rx).await {
                Ok(stream) => stream,
                Err(err) if err.code == "unavailable" => futures::stream::empty().boxed(),
                Err(err) => {
                    let failure = crate::platform::wire::Failure {
                        code: err.code,
                        message: err.message,
                        status: err.status,
                        detail: err.detail,
                    };
                    if let Ok(text) =
                        serde_json::to_string(&crate::view::SyncFrame::Error { failure })
                    {
                        let _ = crate::ride::kernel::ride_connections::emit(
                            channel.to_string(),
                            Some(peer),
                            text,
                        )
                        .await;
                    }
                    return;
                }
            };
            while let Some(text) = text_stream.next().await {
                if crate::ride::kernel::ride_connections::emit(
                    channel.to_string(),
                    Some(peer.clone()),
                    text,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
    }
}
