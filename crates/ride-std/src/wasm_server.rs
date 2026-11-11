//! Complete Wasm daemon server (`StdComponent`) executing inside `ride-kernel`.
//!
//! Hosts the workspace (`Ride`), `AuthState`, `Machines`, `OwnClient`,
//! `ResourceHub`, all HTTP routes (`"http.handle"` / `"http.exec.*"`), all
//! WebSocket streams (`"http.ws"` / `"http.ws.in"` / `"http.ws.close"`), and
//! AI protocol streaming (`"ai.stream"` / `"ai.<protocol>"`).

use crate::ai::{ApiType, Protocol, ProviderConfig, ProviderStreamRequest, ToolCalls};
use crate::daemon::connection::{self, Attachment, Machines, serve_own_client};
use crate::daemon::credential::{self, AuthState};
use crate::daemon::health::ResourceHub;
use crate::daemon::http::{ServeError, ServerResponse};
use crate::daemon::{
    WorkspaceOpenInit, agents, bundles, media, narrators, prompts, stories, tools,
};
use crate::ride::kernel::bus;
use crate::rt::{HttpSseRequest, WireHttpRequest, WireHttpResponse, WireWsOpen};
use crate::runtime::Ride;
use crate::{
    BusError, CallContext, Capability, Frame, ModuleManifest, ModulePhase, ModuleTarget, wit_stream,
};
use base64::Engine;
use futures::StreamExt;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct HostedDaemonState {
    workspace: Arc<Ride>,
    auth: AuthState,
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

pub fn build_manifest() -> ModuleManifest {
    let mut provides = vec![
        cap("provider", "ai.stream"),
        cap("provider", "ai.openai_chat_complete"),
        cap("provider", "ai.openai_responses"),
        cap("provider", "ai.anthropic_messages"),
    ];
    for name in crate::ai::provider_names() {
        provides.push(cap("provider", &format!("ai.provider.{name}")));
    }
    ModuleManifest {
        name: "ride-std".into(),
        version: "0.1.0".into(),
        target: ModuleTarget::Kernel,
        phase: ModulePhase::Core,
        routes: vec![
            "__ride_pump".into(),
            "workspace.open".into(),
            "http.handle".into(),
            "http.exec.auth".into(),
            "http.exec.line".into(),
            "http.exec.eof".into(),
            "http.ws".into(),
            "ai.configure".into(),
            "ai.api_types".into(),
        ],
        provides,
        subscribes: vec![
            "config.providers".into(),
            "http.ws.in".into(),
            "http.ws.close".into(),
        ],
    }
}

fn cap(kind: &str, name: &str) -> Capability {
    Capability {
        kind: kind.into(),
        name: name.into(),
        meta: String::new(),
    }
}

pub async fn handle_call(target: String, input: Frame) -> Result<Frame, BusError> {
    match target.as_str() {
        "__ride_pump" => {
            crate::rt::pump_forever().await;
            Ok(Frame {
                head: String::new(),
                body: Vec::new(),
            })
        }
        "workspace.open" => {
            let init: WorkspaceOpenInit =
                serde_json::from_slice(&input.body).map_err(|e| e.to_string())?;
            open_workspace(init).await?;
            Ok(Frame {
                head: "workspace.open".into(),
                body: Vec::new(),
            })
        }
        "http.handle" => {
            let req: WireHttpRequest =
                serde_json::from_slice(&input.body).map_err(|e| e.to_string())?;
            let resp = dispatch_http(req).await;
            let wire = WireHttpResponse {
                status: resp.status,
                headers: resp.headers,
                body_b64: base64::engine::general_purpose::STANDARD.encode(&resp.body),
            };
            Ok(Frame {
                head: wire.status.to_string(),
                body: serde_json::to_vec(&wire).map_err(|e| e.to_string())?,
            })
        }
        "http.exec.auth" => {
            let req: WireHttpRequest =
                serde_json::from_slice(&input.body).map_err(|e| e.to_string())?;
            let state = daemon_state()?;
            state
                .auth
                .authorize(&req.method, &req.headers)
                .map_err(BusError::unauthorized)?;
            Ok(Frame {
                head: "ok".into(),
                body: Vec::new(),
            })
        }
        "http.exec.line" => {
            let state = daemon_state()?;
            let (done, body) =
                connection::server::exec_line(&state.machines, &input.head, &input.body)?;
            Ok(Frame {
                head: if done { "done".into() } else { "more".into() },
                body,
            })
        }
        "http.exec.eof" => {
            let state = daemon_state()?;
            let body = connection::server::exec_eof(&state.machines, &input.head, &input.body)?;
            Ok(Frame {
                head: "done".into(),
                body,
            })
        }
        "ai.configure" => {
            let map: BTreeMap<String, ProviderConfig> =
                serde_json::from_slice(&input.body).map_err(|err| err.to_string())?;
            crate::ai::set_providers(map);
            Ok(Frame {
                head: String::new(),
                body: Vec::new(),
            })
        }
        "ai.api_types" => {
            let all: Vec<&'static str> = ApiType::ALL.into_iter().map(ApiType::name).collect();
            let body = serde_json::to_vec(&json!({
                "all": all,
                "default": ApiType::default().name(),
            }))
            .map_err(|err| err.to_string())?;
            Ok(Frame {
                head: "ai.api_types".into(),
                body,
            })
        }
        other => Err(BusError::not_found(format!(
            "unknown ride-std service `{other}`"
        ))),
    }
}

pub async fn handle_on_event(topic: String, event: Frame) {
    match topic.as_str() {
        "config.providers" => {
            if let Ok(map) = serde_json::from_slice::<BTreeMap<String, ProviderConfig>>(&event.body)
            {
                crate::ai::set_providers(map);
            }
        }
        "http.ws.in" => {
            if let Ok(text) = String::from_utf8(event.body.clone())
                && let Some(tx) = WS_INBOUND
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&event.head)
                    .cloned()
            {
                let _ = tx.send(text);
            }
        }
        "http.ws.close" => {
            WS_INBOUND
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&event.head);
        }
        _ => {}
    }
}

pub async fn handle_open(
    target: String,
    input: Frame,
) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    if target == "http.ws" {
        let open_req: WireWsOpen =
            serde_json::from_slice(&input.body).map_err(|e| e.to_string())?;
        return open_ws(open_req).await;
    }
    if target.starts_with("ai.") {
        return open_ai_stream(&target, input).await;
    }
    Err(BusError::not_found(format!(
        "unknown ride-std stream `{target}`"
    )))
}

async fn open_workspace(init: WorkspaceOpenInit) -> Result<(), BusError> {
    connection::set_host_identity(init.machine_code.clone(), init.host_os, init.host_arch);
    let paths = crate::daemon::RidePaths::new(init.config.home.clone());
    let root = paths.root().to_path_buf();
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

    let machines = Machines::default();
    let workspace = Ride::open(&root, init.config.config, |ride| {
        tools::offered(ride, machines.clone())
    })
    .await
    .map_err(|e| e.to_string())?;

    let own_id = connection::draw_connect_id();
    let own_client = serve_own_client(
        &machines,
        &own_id,
        &init.machine_code,
        &root.display().to_string(),
    );
    let auth = AuthState::open(&paths).map_err(|e| e.to_string())?;
    auth.admit(init.config.remote_secret)
        .await
        .map_err(|e| e.to_string())?;

    prompts::serve_inboxes(workspace.clone());
    let health = ResourceHub::new();

    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(HostedDaemonState {
        workspace,
        auth,
        machines,
        health,
        own_client: Some(own_client),
    }));
    Ok(())
}

async fn dispatch_http(req: WireHttpRequest) -> ServerResponse {
    let body = base64::engine::general_purpose::STANDARD
        .decode(req.body_b64.as_bytes())
        .unwrap_or_default();
    let state = match daemon_state() {
        Ok(s) => s,
        Err(msg) => return ServerResponse::text(503, msg.message),
    };

    // Public challenge-response auth endpoints
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api/auth/challenge") => {
            return credential::challenge::handle_challenge(&state.auth);
        }
        ("POST", "/api/auth/token") => {
            return credential::challenge::handle_token(&state.auth, &body);
        }
        _ => {}
    }

    if let Err(reason) = state.auth.authorize(&req.method, &req.headers) {
        return ServerResponse::text(401, reason);
    }

    let path = req.path.as_str();
    let method = req.method.as_str();
    let ws = &state.workspace;

    let result: Result<ServerResponse, ServeError> = match (method, path) {
        ("GET", "/api/config") => Ok(agents::handle_get_config(ws)),
        ("PUT", "/api/config") => agents::handle_put_config(ws, &body),
        ("PATCH", "/api/config") => agents::handle_patch_config(ws, &body),
        ("POST", "/api/config/reload") => agents::handle_reload(ws, &state.auth).await,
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
            } else if let Some(rest) = path.strip_prefix("/api/stories/") {
                if let Some(id) = rest.strip_suffix("/narrators")
                    && method == "POST"
                {
                    stories::handle_start_narrator(ws, &percent_decode(id), &body).await
                } else if let Some(id) = rest.strip_suffix("/export")
                    && method == "GET"
                {
                    bundles::handle_export_story(ws, &percent_decode(id)).await
                } else if !rest.contains('/') && method == "DELETE" {
                    stories::handle_delete_story(ws, &percent_decode(rest)).await
                } else {
                    return ServerResponse::text(404, "not found");
                }
            } else if let Some(id) = path.strip_prefix("/api/narrators/")
                && !id.contains('/')
                && method == "DELETE"
            {
                narrators::handle_delete_narrator(ws, &percent_decode(id)).await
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

async fn open_ws(
    req: WireWsOpen,
) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    let state = daemon_state()?;
    state
        .auth
        .authorize("GET", &req.headers)
        .map_err(BusError::unauthorized)?;

    let (in_tx, in_rx) = unbounded_channel::<String>();
    let conn_id = req.conn_id.clone();

    let mut text_stream = match req.path.as_str() {
        "/api/models/events" => agents::ws_models(state.workspace.clone()),
        "/api/agents/events" => agents::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "/api/stories/events" => stories::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "/api/narrators/events" => narrators::ws_changes(state.workspace.clone())
            .await
            .map_err(ServeError::into_ws_error)?,
        "/api/health/events" => crate::daemon::health::ws_events(&state.health),
        "/api/dispatch" => {
            connection::server::ws_dispatch(&state.machines, &req.headers, &req.query)?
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

    let (mut writer, reader) = wit_stream::new::<Result<Frame, BusError>>();
    crate::rt::spawn(async move {
        let mut closed_probe = WS_INBOUND
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&conn_id);
        while closed_probe {
            let Some(text) = text_stream.next().await else {
                break;
            };
            let frame = Frame {
                head: "ws".into(),
                body: text.into_bytes(),
            };
            if writer.write_one(Ok(frame)).await.is_some() {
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

async fn open_ai_stream(
    target: &str,
    input: Frame,
) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    let req: ProviderStreamRequest =
        serde_json::from_slice(&input.body).map_err(|err| err.to_string())?;
    let provider_name = if !req.provider.is_empty() {
        req.provider.as_str()
    } else {
        input.head.as_str()
    };
    let endpoint = crate::ai::resolve_endpoint(target, provider_name)?;
    let protocol = Protocol::new(&endpoint);
    let (url, headers, body) =
        protocol.http_spec(&req.model, &req.session, &req.prompts, &req.tools);
    let sse_req = HttpSseRequest {
        url: url.clone(),
        headers,
        body,
    };
    let req_frame = Frame {
        head: url,
        body: serde_json::to_vec(&sse_req).map_err(|err| err.to_string())?,
    };

    let (mut writer, reader) = wit_stream::new::<Result<Frame, BusError>>();
    match bus::open(
        CallContext::default(),
        "http.sse.stream".into(),
        req_frame.clone(),
    )
    .await
    {
        Ok(mut sse_reader) => {
            crate::rt::spawn(async move {
                let mut calls = ToolCalls::default();
                while let Some(item) = sse_reader.next().await {
                    let frame = match item {
                        Ok(frame) => frame,
                        Err(err) => {
                            let _ = writer.write_one(Err(err)).await;
                            return;
                        }
                    };
                    let Ok(data) = String::from_utf8(frame.body) else {
                        continue;
                    };
                    match protocol.step_frame(&mut calls, &data) {
                        Ok(Some(deltas)) => {
                            for delta in deltas {
                                if let Ok(body) = serde_json::to_vec(&delta) {
                                    let out = Frame {
                                        head: "delta".into(),
                                        body,
                                    };
                                    if writer.write_one(Ok(out)).await.is_some() {
                                        return;
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(_) => return,
                    }
                }
                for delta in calls.stop_all() {
                    if let Ok(body) = serde_json::to_vec(&delta) {
                        let out = Frame {
                            head: "delta".into(),
                            body,
                        };
                        if writer.write_one(Ok(out)).await.is_some() {
                            return;
                        }
                    }
                }
            });
        }
        Err(_) => {
            let resp = bus::call(CallContext::default(), "http.sse".into(), req_frame).await?;
            let raw_frames: Vec<String> =
                serde_json::from_slice(&resp.body).map_err(|err| err.to_string())?;
            let deltas = protocol
                .parse_frames(&raw_frames)
                .map_err(|err| err.to_string())?;
            crate::rt::spawn(async move {
                for delta in deltas {
                    if let Ok(body) = serde_json::to_vec(&delta) {
                        let out = Frame {
                            head: "delta".into(),
                            body,
                        };
                        if writer.write_one(Ok(out)).await.is_some() {
                            return;
                        }
                    }
                }
            });
        }
    }
    Ok(reader)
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
