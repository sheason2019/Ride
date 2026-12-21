//! Scoped `kernel::module_rpc` and `kernel::module_stream`
//! handlers for `ride-std-client`, keeping all chat/agent/session/media state
//! isolated inside `ride-std-client` without any `ride-std`-specific host logic.

use std::collections::BTreeSet;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use wit_bindgen::rt::async_support::spawn_local;

use crate::client::conversation::Snapshot;
use crate::client::daemon_client::DaemonClient;
use crate::client::{
    CLIENT, current_conversation, from_api_err, prompt_at, resolve_slash, run_slash, send_chat,
    start_agent,
};
use crate::protocol::wire::decode_bytes;
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_client::view::{
    ClientSnapshot, ConversationMove, CreateAgentRequest, LiveState, MessageDraft, ModelView,
    RowsMove, StartAgentRequest,
};
use crate::view::slash::catalog;
use crate::view::{PublicModel, models_summary};

pub const STREAM_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/client#stream";
const BATCH_WINDOW: Duration = Duration::from_millis(20);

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

fn build_live_state(held: Option<&Snapshot>) -> LiveState {
    let snap = current_conversation(held);
    match snap {
        Some(snapshot) => LiveState {
            inbox: snapshot.inbox,
            busy: snapshot.is_busy,
            state_label: snapshot.state_label,
            started: snapshot.row_count > 0,
            row_count: snapshot.row_count,
        },
        None => LiveState {
            inbox: Vec::new(),
            busy: false,
            state_label: None,
            started: false,
            row_count: 0,
        },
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
    PanelAction {
        row_id: String,
        action: String,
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
        #[serde(default)]
        item_id: Option<String>,
    },
    SendInboxNow {
        #[serde(default)]
        agent_id: Option<String>,
        item_id: String,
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
    ReloadConfig,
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
        id: None,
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
        | ClientRpc::PanelAction { .. }
        | ClientRpc::RowCount { .. }
        | ClientRpc::PromptAt { .. }
        | ClientRpc::LiveState
        | ClientRpc::SendChat { .. }
        | ClientRpc::Interrupt { .. }
        | ClientRpc::Compact { .. }
        | ClientRpc::Withdraw { .. }
        | ClientRpc::SendInboxNow { .. }
        | ClientRpc::RunSlash { .. }
        | ClientRpc::ResolveSlash { .. } => run_session_rpc(&client, req).await,
        ClientRpc::StartAgent { .. }
        | ClientRpc::CreateAgent { .. }
        | ClientRpc::GetAgent { .. }
        | ClientRpc::DeleteAgent { .. }
        | ClientRpc::SetModel { .. }
        | ClientRpc::SetEffort { .. } => run_agent_rpc(&client, req).await,
        ClientRpc::ReloadConfig => run_config_rpc(&client).await,
        ClientRpc::UploadMediaBytes { .. }
        | ClientRpc::MediaSize { .. }
        | ClientRpc::MediaPath { .. }
        | ClientRpc::MediaOk { .. } => run_media_rpc(&client, req).await,
    }
}

async fn run_session_rpc(client: &DaemonClient, req: ClientRpc) -> Result<Value, String> {
    match req {
        ClientRpc::Snapshot => {
            let selected = client.selected();
            let raw_agents = client.agent_list().borrow().clone().unwrap_or_default();
            let agents =
                crate::view::slots::build_agent_views(selected.as_deref(), &raw_agents).await;
            let panel_rows =
                crate::view::slots::gather_panels(selected.as_deref(), &raw_agents).await;
            let models: Vec<ModelView> = client
                .models()
                .borrow()
                .as_ref()
                .map(|list| list.iter().map(crate::view::model_view).collect())
                .unwrap_or_default();
            let mut commands = catalog();
            commands.extend(crate::view::slots::gather_commands().await);
            let chrome_slots =
                crate::view::slots::gather_chrome(selected.as_deref(), &raw_agents).await;
            let live_state = build_live_state(client.conversation().borrow().as_ref());
            let snap = ClientSnapshot {
                agents,
                models,
                commands,
                chrome_slots,
                panel_rows,
                selected,
                live_state,
            };
            Ok(json!(snap))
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
        ClientRpc::PanelAction { row_id, action } => {
            let handled = crate::view::slots::run_panel_action(
                client.selected().as_deref(),
                &row_id,
                &action,
            )
            .await
            .map_err(err_str)?;
            Ok(json!({ "handled": handled }))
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
        ClientRpc::LiveState => Ok(json!(build_live_state(
            client.conversation().borrow().as_ref()
        ))),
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
        ClientRpc::Withdraw { agent_id, item_id } => {
            let id = require_agent(client, agent_id)?;
            let item = client
                .agents
                .withdraw(&id, item_id.as_deref())
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            let withdrawn = item.as_ref().map(crate::client::conversation::take_back);
            client.refresh_pending(&id).await;
            Ok(json!(withdrawn))
        }
        ClientRpc::SendInboxNow { agent_id, item_id } => {
            let id = require_agent(client, agent_id)?;
            client
                .agents
                .send_now(&id, &item_id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            client.refresh_pending(&id).await;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::RunSlash { agent_id, line } => {
            run_slash(agent_id, line).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        ClientRpc::ResolveSlash { line, selected } => Ok(resolve_slash_json(&line, selected).await),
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
            Ok(json!(agent))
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
            Ok(json!(crate::view::agent_view(&info)))
        }
        ClientRpc::GetAgent { id } => {
            let info = client
                .agents
                .get(&id)
                .await
                .map_err(|e| err_str(from_api_err(e)))?;
            Ok(json!(crate::view::agent_view(&info)))
        }
        ClientRpc::DeleteAgent { id } => {
            let removed = crate::client::delete_agent_by_id(client, id)
                .await
                .map_err(err_str)?;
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
        _ => unreachable!(),
    }
}

async fn run_config_rpc(client: &DaemonClient) -> Result<Value, String> {
    let models = client
        .agents
        .reload()
        .await
        .map_err(|e| err_str(from_api_err(e)))?;
    let views: Vec<ModelView> = models.iter().map(crate::view::model_view).collect();
    Ok(json!({
        "summary": models_summary(&models),
        "models": views,
    }))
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

pub(crate) async fn handle_rpc(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ClientRpc = serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let val = run_rpc(req).await?;
    serde_json::to_vec(&val).map_err(|err| err.to_string())
}

fn send_chunk(d: &Delivery, payload: Value) -> bool {
    let Ok(bytes) = serde_json::to_vec(&payload) else {
        return true;
    };
    d.reply_chunk(&bytes).is_ok()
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
            ConversationMove::Rows(RowsMove {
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

fn send_models(d: &Delivery, items: &[PublicModel]) -> bool {
    let list: Vec<ModelView> = items.iter().map(crate::view::model_view).collect();
    send_chunk(d, json!({ "type": "models", "data": list }))
}

async fn send_chrome_and_panels(
    d: &Delivery,
    selected: Option<&str>,
    raw: &[crate::view::AgentInfo],
) -> bool {
    let chrome = crate::view::slots::gather_chrome(selected, raw).await;
    if !send_chunk(d, json!({ "type": "chrome", "data": chrome })) {
        return false;
    }
    let panels = crate::view::slots::gather_panels(selected, raw).await;
    send_chunk(d, json!({ "type": "panels", "data": panels }))
}

async fn send_agents_and_panels(
    d: &Delivery,
    selected: Option<&str>,
    raw: &[crate::view::AgentInfo],
) -> bool {
    let list = crate::view::slots::build_agent_views(selected, raw).await;
    let panels = crate::view::slots::gather_panels(selected, raw).await;
    send_chunk(d, json!({ "type": "agents", "data": list }))
        && send_chunk(d, json!({ "type": "panels", "data": panels }))
}

pub(crate) async fn serve_stream(d: Delivery) {
    let client = ensure_client();
    let mut agents = client.agent_list();
    let mut models = client.models();
    let mut errors = client.errors();
    let held = client.conversation();
    let mut moves = client.watch_moves();
    let mut ext_changed = crate::view::slots::subscribe_ext_changed();

    let init_raw_agents = agents.borrow_and_update().clone().unwrap_or_default();
    if !send_agents_and_panels(&d, client.selected().as_deref(), &init_raw_agents).await {
        return;
    }
    let init_models = models.borrow_and_update().clone().unwrap_or_default();
    if !send_models(&d, &init_models) {
        return;
    }
    let mut cmd_list = catalog();
    cmd_list.extend(crate::view::slots::gather_commands().await);
    if !send_chunk(&d, json!({ "type": "commands", "data": cmd_list })) {
        return;
    }
    let init_chrome =
        crate::view::slots::gather_chrome(client.selected().as_deref(), &init_raw_agents).await;
    if !send_chunk(&d, json!({ "type": "chrome", "data": init_chrome })) {
        return;
    }
    let init_live = build_live_state(held.borrow().as_ref());
    if !send_chunk(
        &d,
        json!({
            "type": "conversation_step",
            "selected": client.selected(),
            "step": ConversationMove::Whole,
            "live": init_live,
        }),
    ) {
        return;
    }

    let (batch_tx, mut batch_rx) = mpsc::unbounded_channel::<ConversationMove>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let client_for_moves = client.clone();
    let held_for_moves = held.clone();
    let agents_for_moves = agents.clone();
    let mut move_task = spawn_local(async move {
        loop {
            let Some(first) = batch_rx.recv().await else {
                break;
            };
            let mut pending = Some(first);
            let deadline = crate::network::sleep(BATCH_WINDOW);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    biased;
                    next = batch_rx.recv() => match next {
                        Some(m) => push_move(&mut pending, m),
                        None => break,
                    },
                    () = &mut deadline => break,
                }
            }
            if let Some(moved) = pending.take() {
                let is_whole = matches!(moved, ConversationMove::Whole);
                let sel = client_for_moves.selected();
                let live = build_live_state(held_for_moves.borrow().as_ref());
                if out_tx
                    .send(json!({
                        "type": "conversation_step",
                        "selected": sel,
                        "step": &moved,
                        "live": live,
                    }))
                    .is_err()
                {
                    break;
                }
                if is_whole {
                    let raw = agents_for_moves.borrow().clone().unwrap_or_default();
                    let chrome = crate::view::slots::gather_chrome(sel.as_deref(), &raw).await;
                    let panels = crate::view::slots::gather_panels(sel.as_deref(), &raw).await;
                    if out_tx
                        .send(json!({ "type": "chrome", "data": chrome }))
                        .is_err()
                        || out_tx
                            .send(json!({ "type": "panels", "data": panels }))
                            .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    let cancelled = d.wait_cancelled();
    tokio::pin!(cancelled);
    loop {
        tokio::select! {
            () = &mut cancelled => break,
            Some(payload) = out_rx.recv() => {
                if !send_chunk(&d, payload) {
                    break;
                }
            }
            Ok(()) = agents.changed() => {
                let raw = agents.borrow_and_update().clone().unwrap_or_default();
                if !send_agents_and_panels(&d, client.selected().as_deref(), &raw).await {
                    break;
                }
            }
            Ok(()) = ext_changed.recv() => {
                let mut cmd_list = catalog();
                cmd_list.extend(crate::view::slots::gather_commands().await);
                if !send_chunk(&d, json!({ "type": "commands", "data": cmd_list })) {
                    break;
                }
                let raw = agents.borrow().clone().unwrap_or_default();
                if !send_chrome_and_panels(&d, client.selected().as_deref(), &raw).await {
                    break;
                }
                let _ = batch_tx.send(ConversationMove::Whole);
            }
            Ok(()) = models.changed() => {
                let list = models.borrow_and_update().clone().unwrap_or_default();
                if !send_models(&d, &list) {
                    break;
                }
            }
            Ok(()) = errors.changed() => {
                let err = errors.borrow_and_update().clone();
                if let Some(failure) = err.daemon().cloned().or(err.agent.clone())
                    && !send_chunk(&d, json!({ "type": "error", "error": failure }))
                {
                    break;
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
}

async fn resolve_slash_json(line: &str, selected: u32) -> Value {
    json!(resolve_slash(line, selected).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_slash_json_returns_full_slash_answer_payload() {
        let commands = crate::client::catalog();
        let val = json!(crate::client::resolve_slash_with(
            "/models gpt-5",
            0,
            &commands
        ));
        assert_eq!(val["line"], "/models gpt-5");
        assert_eq!(val["name"], "models");
        assert_eq!(val["args"], "gpt-5");
        assert!(val["scope"].is_string());
        assert!(val["action"].is_string());

        let local = json!(crate::client::resolve_slash_with("/he", 0, &commands));
        assert_eq!(local["line"], "/help");
        assert_eq!(local["name"], "help");
        assert_eq!(local["args"], "");
        assert_eq!(local["scope"], "Local");
        assert_eq!(local["action"], "Help");

        assert!(
            json!(crate::client::resolve_slash_with(
                "plain text",
                0,
                &commands
            ))
            .is_null()
        );
    }

    #[test]
    fn prompt_view_json_contract_uses_pascal_variants_and_snake_fields() {
        use crate::ride::std_client::view::{
            BadgeTone, ChatPart, ContentPart, FilePart, ImageAttachment, ImageDimension,
            NoticePart, PromptRole, PromptStatus, PromptView, SlotBadge, ThinkingPart,
            ToolDisplayStyle, ToolPart, ToolSection, ToolStatus, VideoPart,
        };
        let samples = vec![
            PromptView {
                id: "u0".into(),
                role: PromptRole::User,
                status: PromptStatus::Complete,
                badges: vec![SlotBadge {
                    text: Some("alice".into()),
                    live_since_ms: None,
                    tone: BadgeTone::Accent,
                }],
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
                badges: vec![],
                images: vec![],
                parts: vec![
                    ChatPart::Thinking(ThinkingPart {
                        text: "step by step".into(),
                        ended: true,
                        badges: vec![],
                    }),
                    ChatPart::Tool(ToolPart {
                        call_id: "call_1".into(),
                        name: "bash".into(),
                        icon: Some("terminal".into()),
                        label: Some("Run".into()),
                        label_i18n: vec![],
                        running_label: None,
                        running_label_i18n: vec![],
                        summary: Some("cargo test".into()),
                        location: Some("crates/ride-ratatui".into()),
                        display_style: ToolDisplayStyle::Code,
                        tail_preview: false,
                        arguments: Some("{\"cmd\":\"cargo test\"}".into()),
                        media: vec![],
                        preview: Some("ok".into()),
                        sections: vec![ToolSection {
                            label: "output".into(),
                            text: "ok".into(),
                            tone: BadgeTone::Muted,
                        }],
                        badges: vec![],
                        status: ToolStatus::Succeeded,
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
        assert_eq!(v[0]["badges"][0]["text"], "alice");
        assert!(v[0]["parts"][0]["Content"]["text"].is_string());
        assert_eq!(v[1]["role"], "Assistant");
        assert!(v[1]["parts"][0]["Thinking"]["badges"].is_array());
        assert_eq!(v[1]["parts"][1]["Tool"]["icon"], "terminal");
        assert_eq!(v[1]["parts"][1]["Tool"]["display_style"], "Code");
        assert_eq!(v[1]["parts"][1]["Tool"]["status"], "Succeeded");
        assert_eq!(v[1]["parts"][5]["Notice"]["Failed"], "boom");
    }
}
