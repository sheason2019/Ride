//! Scoped `kernel::module_rpc`, `kernel::ext_http`, and `kernel::module_stream`
//! handlers for `ride-std-client`, keeping all chat/agent/session/media state
//! isolated inside `ride-std-client` without any `ride-std`-specific host logic.

use std::collections::{BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use wit_bindgen::rt::async_support::{JoinHandle, spawn_local};

use crate::client::conversation::Snapshot;
use crate::client::daemon_client::DaemonClient;
use crate::client::{
    CLIENT, current_conversation, from_api_err, prompt_at, resolve_slash, run_slash, send_chat,
    start_agent,
};
use crate::exports::ride::std_client::view::{
    AgentState, AgentView, ConversationMove, CreateAgentRequest, MessageDraft, ModelView,
    SlashCommand, StartAgentRequest,
};
use crate::protocol::config::{RideConfig, RideConfigPatch};
use crate::protocol::wire::decode_bytes;
use crate::ride::kernel::bus::{self, CallOptions, Context};
use crate::ride::std_provider::types::{ApiType, Effort};
use crate::view::ModelEntry;
use crate::view::slash::catalog;

pub const STREAM_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/client#stream";
const KERNEL_STREAM_CHANNEL: &str = "host/kernel#module/stream";
const BATCH_WINDOW: Duration = Duration::from_millis(20);

static SUBSCRIPTIONS: LazyLock<Mutex<HashMap<String, JoinHandle<()>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn ensure_client() -> DaemonClient {
    if let Some(existing) = CLIENT.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return existing;
    }
    let created = DaemonClient::new("default");
    let mut guard = CLIENT.write().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.as_ref() {
        return existing.clone();
    }
    *guard = Some(created.clone());
    created
}

fn agent_json(agent: &AgentView) -> Value {
    let busy = matches!(agent.state, AgentState::Answering | AgentState::Compacting);
    let interrupted = matches!(agent.state, AgentState::Interrupted);
    let failed = match &agent.state {
        AgentState::Failed(msg) => Some(msg.as_str()),
        _ => None,
    };
    json!({
        "id": agent.id,
        "name": agent.name,
        "model": agent.model,
        "effort": agent.effort,
        "description": agent.description,
        "avatar": agent.avatar,
        "parent_id": agent.parent_id,
        "state": agent.state,
        "seen_at": agent.seen_at,
        "usage": agent.usage,
        "busy": busy,
        "interrupted": interrupted,
        "failed": failed,
        "state_label": agent.state_label,
        "time_label": agent.time_label,
        "status_label": agent.status_label,
        "usage_parts": agent.usage_parts,
        "context_label": agent.context_label,
    })
}

fn model_json(model: &ModelView) -> Value {
    json!({
        "name": model.name,
        "provider": model.provider,
        "id": model.id,
        "default": model.default_model,
        "context_length": model.context_length,
        "max_output_tokens": model.max_output_tokens,
        "input": model.input_modalities,
        "effort": model.efforts,
    })
}

fn command_json(cmd: &SlashCommand) -> Value {
    json!({
        "name": cmd.name,
        "usage": cmd.usage,
        "description": cmd.description,
        "scope": cmd.scope,
        "action": cmd.action,
    })
}

fn live_state_json(held: Option<&Snapshot>) -> Value {
    let snap = current_conversation(held);
    match snap {
        Some(snapshot) => {
            let inbox: Vec<Value> = snapshot
                .inbox
                .iter()
                .map(|d| {
                    json!({
                        "text": d.text,
                        "display_text": d.display_text,
                        "media": d.media,
                    })
                })
                .collect();
            json!({
                "inbox": inbox,
                "busy": snapshot.is_busy,
                "state_label": snapshot.state_label,
                "started": snapshot.row_count > 0,
                "row_count": snapshot.row_count,
            })
        }
        None => json!({
            "inbox": [],
            "busy": false,
            "state_label": Value::Null,
            "started": false,
            "row_count": 0,
        }),
    }
}

fn move_json(moved: &ConversationMove) -> Value {
    match moved {
        ConversationMove::Whole => json!({ "kind": "whole" }),
        ConversationMove::Rows(rows) => json!({
            "kind": "moved",
            "data": { "listing": rows.listing, "changed": rows.changed },
        }),
        ConversationMove::Live => json!({ "kind": "live" }),
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ClientRpc {
    Snapshot,
    Select {
        agent_id: String,
    },
    Unselect,
    Selected,
    OpenSubAgent {
        agent_id: String,
    },
    RowCount {
        #[serde(default)]
        agent_id: Option<String>,
    },
    PromptAt {
        #[serde(default)]
        agent_id: String,
        index: u64,
    },
    LiveState,
    SendChat {
        agent_id: String,
        text: String,
        #[serde(default)]
        media: Vec<String>,
    },
    Interrupt {
        #[serde(default)]
        agent_id: Option<String>,
    },
    Compact {
        #[serde(default)]
        agent_id: Option<String>,
    },
    Withdraw {
        #[serde(default)]
        agent_id: Option<String>,
    },
    RunSlash {
        agent_id: String,
        line: String,
    },
    ResolveSlash {
        line: String,
        #[serde(default)]
        selected: u32,
    },
    StartAgent {
        #[serde(default)]
        name: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        text: String,
        #[serde(default)]
        media: Vec<String>,
    },
    CreateAgent {
        name: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    GetAgent {
        id: String,
    },
    DeleteAgent {
        id: String,
    },
    SetModel {
        #[serde(default)]
        agent_id: Option<String>,
        model: String,
    },
    SetEffort {
        #[serde(default)]
        agent_id: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    ExportBundle {
        agent_id: String,
    },
    ImportBundle {
        bytes_base64: String,
    },
    Meta,
    GetConfig,
    SaveConfig {
        patch: Value,
    },
    ReloadConfig,
    ConfigIssues {
        raw: String,
    },
    ExportSettings,
    ImportSettings {
        raw: String,
    },
    UploadMediaBytes {
        scope: String,
        bytes_base64: String,
    },
    MediaSize {
        scope: String,
        path: String,
    },
    MediaPath {
        scope: String,
        path: String,
    },
    MediaOk {
        path: String,
    },
}

fn require_agent(client: &DaemonClient, agent_id: Option<String>) -> Result<String, String> {
    agent_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| client.selected())
        .ok_or_else(|| "no agent selected".to_string())
}

fn draft_of(text: String, media: Vec<String>) -> MessageDraft {
    MessageDraft {
        display_text: text.clone(),
        text,
        media,
    }
}

fn err_str(err: crate::ClientError) -> String {
    serde_json::to_string(&err).unwrap_or_else(|_| format!("{err:?}"))
}

async fn run_rpc(req: ClientRpc) -> Result<Value, String> {
    let client = ensure_client();
    match req {
        ClientRpc::Snapshot
        | ClientRpc::Select { .. }
        | ClientRpc::Unselect
        | ClientRpc::Selected
        | ClientRpc::OpenSubAgent { .. }
        | ClientRpc::RowCount { .. }
        | ClientRpc::PromptAt { .. }
        | ClientRpc::LiveState
        | ClientRpc::SendChat { .. }
        | ClientRpc::Interrupt { .. }
        | ClientRpc::Compact { .. }
        | ClientRpc::Withdraw { .. }
        | ClientRpc::RunSlash { .. }
        | ClientRpc::ResolveSlash { .. } => run_session_rpc(&client, req).await,
        ClientRpc::StartAgent { .. }
        | ClientRpc::CreateAgent { .. }
        | ClientRpc::GetAgent { .. }
        | ClientRpc::DeleteAgent { .. }
        | ClientRpc::SetModel { .. }
        | ClientRpc::SetEffort { .. }
        | ClientRpc::ExportBundle { .. }
        | ClientRpc::ImportBundle { .. } => run_agent_rpc(&client, req).await,
        ClientRpc::Meta
        | ClientRpc::GetConfig
        | ClientRpc::SaveConfig { .. }
        | ClientRpc::ReloadConfig
        | ClientRpc::ConfigIssues { .. }
        | ClientRpc::ExportSettings
        | ClientRpc::ImportSettings { .. } => run_config_rpc(&client, req).await,
        ClientRpc::UploadMediaBytes { .. }
        | ClientRpc::MediaSize { .. }
        | ClientRpc::MediaPath { .. }
        | ClientRpc::MediaOk { .. } => run_media_rpc(&client, req).await,
    }
}

async fn run_session_rpc(client: &DaemonClient, req: ClientRpc) -> Result<Value, String> {
    match req {
        ClientRpc::Snapshot => {
            let agents: Vec<Value> = client
                .agent_list()
                .borrow()
                .as_ref()
                .map(|list| {
                    list.iter()
                        .map(crate::view::agent_view)
                        .map(|v| agent_json(&v))
                        .collect()
                })
                .unwrap_or_default();
            let models: Vec<Value> = client
                .models()
                .borrow()
                .as_ref()
                .map(|list| {
                    list.iter()
                        .map(crate::view::model_view)
                        .map(|v| model_json(&v))
                        .collect()
                })
                .unwrap_or_default();
            let commands: Vec<Value> = catalog().into_iter().map(|c| command_json(&c)).collect();
            let selected = client.selected();
            let live = live_state_json(client.conversation().borrow().as_ref());
            Ok(json!({
                "agents": agents,
                "models": models,
                "commands": commands,
                "selected": selected,
                "live_state": live,
            }))
        }
        ClientRpc::Select { agent_id } => {
            client
                .select(&agent_id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::Unselect => {
            client
                .unselect()
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::Selected => Ok(json!(client.selected())),
        ClientRpc::OpenSubAgent { agent_id } => {
            let info = client
                .agents
                .get(&agent_id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            if info.meta.parent_id.is_none() {
                return Err("this agent is not a sub-agent".into());
            }
            client
                .select(&agent_id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(agent_json(&crate::view::agent_view(&info)))
        }
        ClientRpc::RowCount { agent_id } => {
            let target = agent_id.filter(|s| !s.is_empty());
            let held = client.conversation().borrow().clone();
            let count = match (&target, held.as_ref()) {
                (Some(id), Some(snap)) if &snap.agent_id != id => 0,
                (_, Some(snap)) => snap.row_count as u64,
                (_, None) => 0,
            };
            Ok(json!(count))
        }
        ClientRpc::PromptAt { agent_id, index } => {
            let row = prompt_at(agent_id, index).await.map_err(err_str)?;
            Ok(json!(row))
        }
        ClientRpc::LiveState => Ok(live_state_json(client.conversation().borrow().as_ref())),
        ClientRpc::SendChat {
            agent_id,
            text,
            media,
        } => {
            send_chat(agent_id, draft_of(text, media))
                .await
                .map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::Interrupt { agent_id } => {
            let id = require_agent(client, agent_id)?;
            client
                .agents
                .interrupt(&id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::Compact { agent_id } => {
            let id = require_agent(client, agent_id)?;
            client
                .agents
                .compact(&id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::Withdraw { agent_id } => {
            let id = require_agent(client, agent_id)?;
            let item = client
                .agents
                .withdraw(&id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            let withdrawn = item.as_ref().map(crate::client::conversation::take_back);
            client.refresh_pending(&id).await;
            Ok(json!(withdrawn.map(|d| json!({
                "text": d.text,
                "display_text": d.display_text,
                "media": d.media,
            }))))
        }
        ClientRpc::RunSlash { agent_id, line } => {
            run_slash(agent_id, line).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::ResolveSlash { line, selected } => Ok(resolve_slash_json(&line, selected)),
        _ => unreachable!(),
    }
}

async fn run_agent_rpc(client: &DaemonClient, req: ClientRpc) -> Result<Value, String> {
    match req {
        ClientRpc::StartAgent {
            name,
            model,
            effort,
            text,
            media,
        } => {
            let req = StartAgentRequest {
                name,
                model,
                effort,
                draft: draft_of(text, media),
            };
            let agent = start_agent(req).await.map_err(err_str)?;
            Ok(agent_json(&agent))
        }
        ClientRpc::CreateAgent {
            name,
            model,
            effort,
        } => {
            let req = CreateAgentRequest {
                name,
                model,
                effort,
            };
            let info = client
                .agents
                .create(&req.name, req.model.as_deref(), req.effort.as_deref())
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(agent_json(&crate::view::agent_view(&info)))
        }
        ClientRpc::GetAgent { id } => {
            let info = client
                .agents
                .get(&id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(agent_json(&crate::view::agent_view(&info)))
        }
        ClientRpc::DeleteAgent { id } => {
            let removed = client
                .agents
                .delete(&id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            client.forget(&id).await;
            Ok(json!(removed))
        }
        ClientRpc::SetModel { agent_id, model } => {
            let id = require_agent(client, agent_id)?;
            client
                .agents
                .set_model(&id, &model)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::SetEffort { agent_id, effort } => {
            let id = require_agent(client, agent_id)?;
            client
                .agents
                .set_effort(&id, effort.as_deref())
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::ExportBundle { agent_id } => {
            let bytes = client
                .agents
                .export(&agent_id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "bytes_base64": crate::protocol::wire::encode_bytes(&bytes) }))
        }
        ClientRpc::ImportBundle { bytes_base64 } => {
            let bytes = decode_bytes(&bytes_base64).map_err(|f| f.message)?;
            let summary = client
                .agents
                .import_bundle(bytes)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!(summary))
        }
        _ => unreachable!(),
    }
}

async fn run_config_rpc(client: &DaemonClient, req: ClientRpc) -> Result<Value, String> {
    match req {
        ClientRpc::Meta => Ok(json!({
            "efforts": Effort::ALL.iter().map(|e| e.name()).collect::<Vec<_>>(),
            "api_types": ApiType::ALL.iter().map(|a| a.name()).collect::<Vec<_>>(),
            "default_api_type": ApiType::OpenaiChatComplete.name(),
        })),
        ClientRpc::GetConfig => {
            let cfg = client
                .agents
                .config()
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!(cfg))
        }
        ClientRpc::SaveConfig { patch } => {
            let patch: RideConfigPatch =
                serde_json::from_value(patch).map_err(|e| e.to_string())?;
            let models = client
                .agents
                .save_config(&patch)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            let views: Vec<Value> = models
                .iter()
                .map(crate::view::model_view)
                .map(|m| model_json(&m))
                .collect();
            Ok(json!(views))
        }
        ClientRpc::ReloadConfig => {
            let models = client
                .agents
                .reload()
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            let views: Vec<Value> = models
                .iter()
                .map(crate::view::model_view)
                .map(|m| model_json(&m))
                .collect();
            Ok(json!({
                "summary": ModelEntry::summary(&models),
                "models": views,
            }))
        }
        ClientRpc::ConfigIssues { raw } => {
            let cfg: RideConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            Ok(json!(cfg.issue_messages()))
        }
        ClientRpc::ExportSettings => {
            let raw = client
                .agents
                .export_settings()
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "raw": raw }))
        }
        ClientRpc::ImportSettings { raw } => {
            let models = client
                .agents
                .import_settings(&raw)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            let views: Vec<Value> = models
                .iter()
                .map(crate::view::model_view)
                .map(|m| model_json(&m))
                .collect();
            Ok(json!(views))
        }
        _ => unreachable!(),
    }
}

async fn run_media_rpc(client: &DaemonClient, req: ClientRpc) -> Result<Value, String> {
    match req {
        ClientRpc::UploadMediaBytes {
            scope,
            bytes_base64,
        } => {
            let bytes = decode_bytes(&bytes_base64).map_err(|f| f.message)?;
            let handle = client
                .media
                .upload_bytes(&scope, bytes)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!({ "handle": handle }))
        }
        ClientRpc::MediaSize { scope, path } => Ok(json!(client.media_cache.size(&scope, &path))),
        ClientRpc::MediaPath { scope, path } => {
            let kept = client
                .media
                .path(&scope, &path)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            let text = kept.to_string_lossy();
            let sandbox_rel = text
                .strip_prefix("/bundle/")
                .unwrap_or(text.as_ref())
                .to_string();
            Ok(json!({ "sandbox_rel": sandbox_rel }))
        }
        ClientRpc::MediaOk { path } => Ok(json!(crate::protocol::wire::is_safe_relative(&path))),
        _ => unreachable!(),
    }
}

pub(crate) async fn handle_rpc(ctx: &Context) -> Result<(), String> {
    let req: ClientRpc = serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    let val = run_rpc(req).await?;
    let bytes = serde_json::to_vec(&val).map_err(|err| err.to_string())?;
    ctx.set_response(bytes.as_slice());
    Ok(())
}

pub(crate) async fn handle_ext_http(ctx: &Context) -> Result<(), String> {
    #[derive(Deserialize)]
    struct HttpReq {
        method: String,
        path: String,
        #[serde(default)]
        body: Vec<u8>,
    }
    let raw = ctx.request();
    let req: HttpReq = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let method = req.method.to_ascii_uppercase();
    let (status, payload) = match (method.as_str(), req.path.as_str()) {
        ("GET", "/snapshot") => match run_rpc(ClientRpc::Snapshot).await {
            Ok(val) => (200, val),
            Err(err) => (500, json!({ "error": err })),
        },
        ("POST", "/media") => {
            #[derive(Deserialize)]
            struct MediaUploadBody {
                scope: String,
                bytes_base64: String,
            }
            match serde_json::from_slice::<MediaUploadBody>(&req.body) {
                Err(err) => (400, json!({ "error": err.to_string() })),
                Ok(b) => match run_rpc(ClientRpc::UploadMediaBytes {
                    scope: b.scope,
                    bytes_base64: b.bytes_base64,
                })
                .await
                {
                    Ok(val) => (200, val),
                    Err(err) => (400, json!({ "error": err })),
                },
            }
        }
        _ => (404, json!({ "error": "client route not found" })),
    };
    let body = serde_json::to_vec(&payload).map_err(|err| err.to_string())?;
    let reply = json!({
        "status": status,
        "content_type": "application/json",
        "headers": [],
        "body": body,
    });
    let bytes = serde_json::to_vec(&reply).map_err(|err| err.to_string())?;
    ctx.set_response(bytes.as_slice());
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum StreamControl {
    Subscribe { subscription_id: String },
    Unsubscribe { subscription_id: String },
}

async fn emit_stream_event(subscription_id: &str, payload: Value) {
    let ctx = Context::new();
    let body = json!({
        "channel": STREAM_CHANNEL,
        "subscription_id": subscription_id,
        "payload": payload,
    });
    if let Ok(bytes) = serde_json::to_vec(&body) {
        ctx.set_request(bytes.as_slice());
        let _ = bus::call(
            KERNEL_STREAM_CHANNEL.to_string(),
            &ctx,
            CallOptions {
                allow_draining: true,
                optional: true,
                target: None,
                timeout_ms: None,
            },
        )
        .await;
    }
}

fn push_move(pending: &mut Option<ConversationMove>, incoming: ConversationMove) {
    *pending = Some(match (pending.take(), incoming) {
        (None, next) => next,
        (Some(ConversationMove::Whole), _) | (_, ConversationMove::Whole) => {
            ConversationMove::Whole
        }
        (Some(ConversationMove::Rows(prev)), ConversationMove::Rows(next)) => {
            let mut merged: BTreeSet<u64> = prev.changed.into_iter().collect();
            merged.extend(next.changed);
            ConversationMove::Rows(crate::exports::ride::std_client::view::RowsMove {
                listing: next.listing.or(prev.listing),
                changed: merged.into_iter().collect(),
            })
        }
        (Some(ConversationMove::Rows(prev)), ConversationMove::Live) => {
            ConversationMove::Rows(prev)
        }
        (Some(ConversationMove::Live), next) => next,
    });
}

fn spawn_subscription(subscription_id: String) -> JoinHandle<()> {
    let client = ensure_client();
    spawn_local(async move {
        let mut agents = client.agent_list();
        let mut models = client.models();
        let mut errors = client.errors();
        let held = client.conversation();
        let mut moves = client.watch_moves();

        let init_agents: Vec<Value> = agents
            .borrow_and_update()
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(crate::view::agent_view)
                    .map(|v| agent_json(&v))
                    .collect()
            })
            .unwrap_or_default();
        emit_stream_event(
            &subscription_id,
            json!({ "type": "agents", "data": init_agents }),
        )
        .await;

        let init_models: Vec<Value> = models
            .borrow_and_update()
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(crate::view::model_view)
                    .map(|v| model_json(&v))
                    .collect()
            })
            .unwrap_or_default();
        emit_stream_event(
            &subscription_id,
            json!({ "type": "models", "data": init_models }),
        )
        .await;

        let cmds: Vec<Value> = catalog().into_iter().map(|c| command_json(&c)).collect();
        emit_stream_event(
            &subscription_id,
            json!({ "type": "commands", "data": cmds }),
        )
        .await;

        let init_live = live_state_json(held.borrow().as_ref());
        emit_stream_event(
            &subscription_id,
            json!({
                "type": "conversation_step",
                "selected": client.selected(),
                "step": { "kind": "whole" },
                "live": init_live,
            }),
        )
        .await;

        let (batch_tx, mut batch_rx) = mpsc::unbounded_channel::<ConversationMove>();
        let sub_for_moves = subscription_id.clone();
        let client_for_moves = client.clone();
        let held_for_moves = held.clone();
        let mut move_task = spawn_local(async move {
            loop {
                let first = match batch_rx.recv().await {
                    Some(m) => m,
                    None => break,
                };
                let mut pending = Some(first);
                let deadline = crate::network::sleep(BATCH_WINDOW);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        biased;
                        next = batch_rx.recv() => {
                            match next {
                                Some(m) => push_move(&mut pending, m),
                                None => break,
                            }
                        }
                        () = &mut deadline => break,
                    }
                }
                if let Some(moved) = pending.take() {
                    let live = live_state_json(held_for_moves.borrow().as_ref());
                    emit_stream_event(
                        &sub_for_moves,
                        json!({
                            "type": "conversation_step",
                            "selected": client_for_moves.selected(),
                            "step": move_json(&moved),
                            "live": live,
                        }),
                    )
                    .await;
                }
            }
        });

        loop {
            tokio::select! {
                Ok(()) = agents.changed() => {
                    let list: Vec<Value> = agents
                        .borrow_and_update()
                        .as_ref()
                        .map(|items| {
                            items
                                .iter()
                                .map(crate::view::agent_view)
                                .map(|v| agent_json(&v))
                                .collect()
                        })
                        .unwrap_or_default();
                    emit_stream_event(&subscription_id, json!({ "type": "agents", "data": list })).await;
                }
                Ok(()) = models.changed() => {
                    let list: Vec<Value> = models
                        .borrow_and_update()
                        .as_ref()
                        .map(|items| {
                            items
                                .iter()
                                .map(crate::view::model_view)
                                .map(|v| model_json(&v))
                                .collect()
                        })
                        .unwrap_or_default();
                    emit_stream_event(&subscription_id, json!({ "type": "models", "data": list })).await;
                }
                Ok(()) = errors.changed() => {
                    let err = errors.borrow_and_update().clone();
                    if let Some(failure) = err.daemon().cloned().or(err.agent.clone()) {
                        emit_stream_event(&subscription_id, json!({ "type": "error", "error": failure })).await;
                    }
                }
                moved = moves.recv() => {
                    let moved = match moved {
                        Ok(m) => m,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => ConversationMove::Whole,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if batch_tx.send(moved).is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
        move_task.cancel();
    })
}

pub(crate) fn cancel_all_subscriptions() {
    let mut guard = SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
    for (_, mut handle) in guard.drain() {
        handle.cancel();
    }
}

pub(crate) async fn handle_stream(ctx: &Context) -> Result<(), String> {
    let ctrl: StreamControl =
        serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    match ctrl {
        StreamControl::Subscribe { subscription_id } => {
            let handle = spawn_subscription(subscription_id.clone());
            let mut guard = SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut old) = guard.insert(subscription_id, handle) {
                old.cancel();
            }
        }
        StreamControl::Unsubscribe { subscription_id } => {
            if let Some(mut old) = SUBSCRIPTIONS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&subscription_id)
            {
                old.cancel();
            }
        }
    }
    ctx.set_response(br#"{"ok":true}"#.as_slice());
    Ok(())
}

fn resolve_slash_json(line: &str, selected: u32) -> Value {
    json!(resolve_slash(line, selected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_slash_json_returns_full_slash_answer_payload() {
        let val = resolve_slash_json("/models gpt-5", 0);
        assert_eq!(val["line"], "/models gpt-5");
        assert_eq!(val["name"], "models");
        assert_eq!(val["args"], "gpt-5");
        assert!(val["scope"].is_string());
        assert!(val["action"].is_string());

        let local = resolve_slash_json("/he", 0);
        assert_eq!(local["line"], "/help");
        assert_eq!(local["name"], "help");
        assert_eq!(local["args"], "");
        assert_eq!(local["scope"], "Local");
        assert_eq!(local["action"], "Help");

        assert!(resolve_slash_json("plain text", 0).is_null());
    }

    #[test]
    fn prompt_view_json_contract_uses_pascal_variants_and_snake_fields() {
        use crate::exports::ride::std_client::view::{
            ChatPart, ContentPart, FilePart, ImageAttachment, ImageDimension, NoticePart,
            PromptRole, PromptStatus, PromptView, SenderView, ThinkingPart, ToolDisplayStyle,
            ToolPart, ToolStatus, VideoPart,
        };
        let samples = vec![
            PromptView {
                id: "u0".into(),
                role: PromptRole::User,
                status: PromptStatus::Complete,
                sender: Some(SenderView {
                    label: "alice".into(),
                    sent_at: Some("2026-12-09T06:00:00Z".into()),
                }),
                images: vec![ImageAttachment {
                    url: "media/1.png".into(),
                    width: Some(100),
                    height: Some(80),
                }],
                parts: vec![ChatPart::Content(ContentPart {
                    text: "hello world".into(),
                    image_sizes: vec![ImageDimension {
                        path: "media/1.png".into(),
                        width: 100,
                        height: 80,
                    }],
                })],
            },
            PromptView {
                id: "a1".into(),
                role: PromptRole::Assistant,
                status: PromptStatus::Complete,
                sender: None,
                images: vec![],
                parts: vec![
                    ChatPart::Thinking(ThinkingPart {
                        text: "step by step".into(),
                        started_at: Some("2026-12-09T06:00:01Z".into()),
                        ended_at: Some("2026-12-09T06:00:02Z".into()),
                        ended: true,
                    }),
                    ChatPart::Tool(ToolPart {
                        call_id: "call_1".into(),
                        name: "bash".into(),
                        verb: Some("Run".into()),
                        summary: Some("cargo test".into()),
                        location: Some("crates/ride-ratatui".into()),
                        display_style: ToolDisplayStyle::Code,
                        tail_preview: false,
                        arguments: Some("{\"cmd\":\"cargo test\"}".into()),
                        media: vec![],
                        output: Some("ok".into()),
                        stderr: None,
                        exit_code: Some(0),
                        status: ToolStatus::Succeeded,
                        started_at: Some("2026-12-09T06:00:02Z".into()),
                        elapsed_ms: Some(120),
                    }),
                    ChatPart::Content(ContentPart {
                        text: "**Final** answer".into(),
                        image_sizes: vec![],
                    }),
                    ChatPart::Video(VideoPart {
                        url: "v.mp4".into(),
                        alt: "demo".into(),
                        width: None,
                        height: None,
                        size: None,
                    }),
                    ChatPart::File(FilePart {
                        url: "f.txt".into(),
                        name: "f.txt".into(),
                        size: Some(42),
                    }),
                    ChatPart::Notice(NoticePart::Failed("boom".into())),
                ],
            },
        ];
        let v = serde_json::to_value(&samples).expect("serialize PromptView");
        assert_eq!(v[0]["role"], "User");
        assert_eq!(v[0]["status"], "Complete");
        assert_eq!(v[0]["sender"]["sent_at"], "2026-12-09T06:00:00Z");
        assert!(v[0]["parts"][0]["Content"]["text"].is_string());
        assert_eq!(v[1]["role"], "Assistant");
        assert!(v[1]["parts"][0]["Thinking"]["started_at"].is_string());
        assert_eq!(v[1]["parts"][1]["Tool"]["display_style"], "Code");
        assert_eq!(v[1]["parts"][1]["Tool"]["status"], "Succeeded");
        assert_eq!(v[1]["parts"][5]["Notice"]["Failed"], "boom");
    }
}
