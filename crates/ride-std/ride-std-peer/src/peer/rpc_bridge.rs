//! Bus RPC, stream, and media handlers for `ride-std-peer`, keeping all
//! chat/agent/session/media state isolated inside `ride-std-peer`.

use std::collections::BTreeSet;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use wit_bindgen::rt::async_support::spawn_local;

use crate::peer::conversation::Snapshot;
use crate::peer::domains;
use crate::peer::session::PeerSession;
use crate::peer::{
    PEER, current_conversation, prompt_at, resolve_slash, run_slash, send_chat, start_agent,
    to_peer_error,
};
use crate::protocol::wire::{Failure, decode_bytes};
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_peer::view::{
    ConversationMove, LiveState, MessageDraft, ModelView, PeerSnapshot, RowsMove, StartAgentRequest,
};
use crate::view::slash::catalog;
use crate::view::{PublicModel, models_summary};

pub const STREAM_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-peer#stream";
pub const MEDIA_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-peer#media";
const BATCH_WINDOW: Duration = Duration::from_millis(20);

pub fn ensure_peer() -> PeerSession {
    if let Some(existing) = PEER.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return existing;
    }
    let created = PeerSession::new("default");
    let mut guard = PEER.write().unwrap_or_else(|e| e.into_inner());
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
enum PeerRpc {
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
    MediaOk {
        path: String,
    },
}

fn require_agent(peer: &PeerSession, agent_id: Option<String>) -> Result<String, String> {
    agent_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| peer.selected())
        .ok_or_else(|| "no agent selected".to_string())
}

fn user_draft(text: String, media: Vec<String>) -> MessageDraft {
    MessageDraft {
        id: None,
        display_text: text.clone(),
        text,
        media,
    }
}

fn err_str(failure: Failure) -> String {
    let err = to_peer_error(failure);
    serde_json::to_string(&err).unwrap_or_else(|_| format!("{err:?}"))
}

async fn run_rpc(req: PeerRpc) -> Result<Value, String> {
    let peer = ensure_peer();
    match req {
        PeerRpc::Snapshot
        | PeerRpc::Select { .. }
        | PeerRpc::Unselect
        | PeerRpc::Selected
        | PeerRpc::PanelAction { .. }
        | PeerRpc::RowCount { .. }
        | PeerRpc::PromptAt { .. }
        | PeerRpc::LiveState
        | PeerRpc::SendChat { .. }
        | PeerRpc::Interrupt { .. }
        | PeerRpc::Compact { .. }
        | PeerRpc::Withdraw { .. }
        | PeerRpc::SendInboxNow { .. }
        | PeerRpc::RunSlash { .. }
        | PeerRpc::ResolveSlash { .. } => run_session_rpc(&peer, req).await,
        PeerRpc::StartAgent { .. }
        | PeerRpc::CreateAgent { .. }
        | PeerRpc::GetAgent { .. }
        | PeerRpc::DeleteAgent { .. }
        | PeerRpc::SetModel { .. }
        | PeerRpc::SetEffort { .. } => run_agent_rpc(&peer, req).await,
        PeerRpc::ReloadConfig => run_config_rpc().await,
        PeerRpc::UploadMediaBytes { .. } | PeerRpc::MediaSize { .. } | PeerRpc::MediaOk { .. } => {
            run_media_rpc(&peer, req).await
        }
    }
}

async fn run_session_rpc(peer: &PeerSession, req: PeerRpc) -> Result<Value, String> {
    match req {
        PeerRpc::Snapshot => {
            let selected = peer.selected();
            let raw_agents = peer.agent_list().borrow().clone().unwrap_or_default();
            let agents =
                crate::view::slots::build_agent_views(selected.as_deref(), &raw_agents).await;
            let panel_rows =
                crate::view::slots::gather_panels(selected.as_deref(), &raw_agents).await;
            let models: Vec<ModelView> = peer
                .models()
                .borrow()
                .as_ref()
                .map(|list| list.iter().map(crate::view::model_view).collect())
                .unwrap_or_default();
            let mut commands = catalog();
            commands.extend(crate::view::slots::gather_commands().await);
            let chrome_slots =
                crate::view::slots::gather_chrome(selected.as_deref(), &raw_agents).await;
            let live_state = build_live_state(peer.conversation().borrow().as_ref());
            let snap = PeerSnapshot {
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
        PeerRpc::Select { agent_id } => {
            peer.select(&agent_id).map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::Unselect => {
            peer.unselect();
            Ok(json!({ "ok": true }))
        }
        PeerRpc::Selected => Ok(json!(peer.selected())),
        PeerRpc::PanelAction { row_id, action } => {
            let handled =
                crate::view::slots::run_panel_action(peer.selected().as_deref(), &row_id, &action)
                    .await;
            Ok(json!({ "handled": handled }))
        }
        PeerRpc::RowCount { agent_id } => {
            let target = agent_id.filter(|s| !s.is_empty());
            let held = peer.conversation().borrow().clone();
            let count = match (&target, held.as_ref()) {
                (Some(id), Some(snap)) if &snap.agent_id != id => 0,
                (_, Some(snap)) => snap.row_count as u64,
                (_, None) => 0,
            };
            Ok(json!(count))
        }
        PeerRpc::PromptAt { agent_id, index } => {
            let row = prompt_at(peer, agent_id, index).await.map_err(err_str)?;
            Ok(json!(row))
        }
        PeerRpc::LiveState => Ok(json!(build_live_state(
            peer.conversation().borrow().as_ref()
        ))),
        PeerRpc::SendChat {
            agent_id,
            text,
            media,
        } => {
            send_chat(peer, agent_id, user_draft(text, media))
                .await
                .map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::Interrupt { agent_id } => {
            let id = require_agent(peer, agent_id)?;
            domains::interrupt(&id).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::Compact { agent_id } => {
            let id = require_agent(peer, agent_id)?;
            domains::compact(&id).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::Withdraw { agent_id, item_id } => {
            let id = require_agent(peer, agent_id)?;
            let item = domains::withdraw(&id, item_id.as_deref())
                .await
                .map_err(err_str)?;
            let withdrawn = item.as_ref().map(crate::view::row::inbox_draft);
            Ok(json!(withdrawn))
        }
        PeerRpc::SendInboxNow { agent_id, item_id } => {
            let id = require_agent(peer, agent_id)?;
            domains::send_now(&id, &item_id).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::RunSlash { agent_id, line } => {
            run_slash(agent_id, line).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::ResolveSlash { line, selected } => Ok(resolve_slash_json(&line, selected).await),
        _ => unreachable!(),
    }
}

async fn run_agent_rpc(peer: &PeerSession, req: PeerRpc) -> Result<Value, String> {
    match req {
        PeerRpc::StartAgent {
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
                draft: user_draft(text, media),
            };
            let agent = start_agent(peer, req).await.map_err(err_str)?;
            Ok(json!(agent))
        }
        PeerRpc::CreateAgent {
            name,
            model,
            effort,
        } => {
            let info = domains::create_agent(&name, model.as_deref(), effort.as_deref())
                .await
                .map_err(err_str)?;
            Ok(json!(crate::view::agent_view(&info)))
        }
        PeerRpc::GetAgent { id } => {
            let info = domains::get_agent(&id).await.map_err(err_str)?;
            Ok(json!(crate::view::agent_view(&info)))
        }
        PeerRpc::DeleteAgent { id } => {
            let removed = crate::peer::delete_agent_by_id(peer, id)
                .await
                .map_err(err_str)?;
            Ok(json!(removed))
        }
        PeerRpc::SetModel { agent_id, model } => {
            let id = require_agent(peer, agent_id)?;
            domains::set_model(&id, &model).await.map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        PeerRpc::SetEffort { agent_id, effort } => {
            let id = require_agent(peer, agent_id)?;
            domains::set_effort(&id, effort.as_deref())
                .await
                .map_err(err_str)?;
            Ok(json!({ "ok": true }))
        }
        _ => unreachable!(),
    }
}

async fn run_config_rpc() -> Result<Value, String> {
    let models = domains::reload_models().await.map_err(err_str)?;
    let views: Vec<ModelView> = models.iter().map(crate::view::model_view).collect();
    Ok(json!({
        "summary": models_summary(&models),
        "models": views,
    }))
}

async fn run_media_rpc(peer: &PeerSession, req: PeerRpc) -> Result<Value, String> {
    match req {
        PeerRpc::UploadMediaBytes {
            scope,
            bytes_base64,
        } => {
            let bytes = decode_bytes(&bytes_base64).map_err(|f| f.message)?;
            let handle = peer
                .media
                .upload_bytes(&scope, bytes)
                .await
                .map_err(err_str)?;
            Ok(json!({ "handle": handle }))
        }
        PeerRpc::MediaSize { scope, path } => Ok(json!(peer.media_cache.size(&scope, &path))),
        PeerRpc::MediaOk { path } => Ok(json!(crate::protocol::wire::is_safe_relative(&path))),
        _ => unreachable!(),
    }
}

#[derive(Deserialize)]
struct MediaReadQuery {
    scope: String,
    path: String,
}

pub(crate) async fn handle_media(d: &Delivery) -> Result<Vec<u8>, String> {
    let query: MediaReadQuery =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let peer = ensure_peer();
    let kept = peer
        .media
        .path(&query.scope, &query.path)
        .await
        .map_err(err_str)?;
    std::fs::read(&kept).map_err(|err| format!("failed to read media `{}`: {err}", query.path))
}

impl PeerRpc {
    fn required_permission(&self) -> (&'static str, Option<&'static str>) {
        match self {
            PeerRpc::Snapshot
            | PeerRpc::Selected
            | PeerRpc::RowCount { .. }
            | PeerRpc::PromptAt { .. }
            | PeerRpc::LiveState
            | PeerRpc::ResolveSlash { .. }
            | PeerRpc::GetAgent { .. }
            | PeerRpc::MediaSize { .. }
            | PeerRpc::MediaOk { .. } => ("session/read", None),
            PeerRpc::Select { .. } => ("session/control", Some("select")),
            PeerRpc::Unselect => ("session/control", Some("unselect")),
            PeerRpc::PanelAction { .. } => ("session/control", Some("panel_action")),
            PeerRpc::SendChat { .. } => ("session/control", Some("send_chat")),
            PeerRpc::Interrupt { .. } => ("session/control", Some("interrupt")),
            PeerRpc::Compact { .. } => ("session/control", Some("compact")),
            PeerRpc::Withdraw { .. } => ("session/control", Some("withdraw")),
            PeerRpc::SendInboxNow { .. } => ("session/control", Some("send_inbox_now")),
            PeerRpc::RunSlash { .. } => ("session/control", Some("run_slash")),
            PeerRpc::StartAgent { .. } => ("session/control", Some("start_agent")),
            PeerRpc::CreateAgent { .. } => ("session/control", Some("create_agent")),
            PeerRpc::DeleteAgent { .. } => ("session/control", Some("delete_agent")),
            PeerRpc::SetModel { .. } => ("session/control", Some("set_model")),
            PeerRpc::SetEffort { .. } => ("session/control", Some("set_effort")),
            PeerRpc::ReloadConfig => ("session/control", Some("reload_config")),
            PeerRpc::UploadMediaBytes { .. } => ("session/control", Some("upload_media_bytes")),
        }
    }
}

pub(crate) async fn handle_rpc(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: PeerRpc = serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let (perm, detail) = req.required_permission();
    d.require_permission(perm.to_string(), detail.map(str::to_string))
        .await?;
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
    let peer = ensure_peer();
    let mut agents = peer.agent_list();
    let mut models = peer.models();
    let mut errors = peer.errors();
    let held = peer.conversation();
    let mut moves = peer.watch_moves();
    let mut ext_changed = crate::view::slots::subscribe_ext_changed();

    let init_raw_agents = agents.borrow_and_update().clone().unwrap_or_default();
    if !send_agents_and_panels(&d, peer.selected().as_deref(), &init_raw_agents).await {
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
        crate::view::slots::gather_chrome(peer.selected().as_deref(), &init_raw_agents).await;
    if !send_chunk(&d, json!({ "type": "chrome", "data": init_chrome })) {
        return;
    }
    let init_live = build_live_state(held.borrow().as_ref());
    if !send_chunk(
        &d,
        json!({
            "type": "conversation_step",
            "selected": peer.selected(),
            "step": ConversationMove::Whole,
            "live": init_live,
        }),
    ) {
        return;
    }

    let (batch_tx, mut batch_rx) = mpsc::unbounded_channel::<ConversationMove>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let peer_for_moves = peer.clone();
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
                let sel = peer_for_moves.selected();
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
                if !send_agents_and_panels(&d, peer.selected().as_deref(), &raw).await {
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
                if !send_chrome_and_panels(&d, peer.selected().as_deref(), &raw).await {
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
                if let Some(failure) = err.central().cloned().or(err.agent.clone())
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
        let commands = crate::peer::catalog();
        let val = json!(crate::peer::resolve_slash_with(
            "/models gpt-5",
            0,
            &commands
        ));
        assert_eq!(val["line"], "/models gpt-5");
        assert_eq!(val["name"], "models");
        assert_eq!(val["args"], "gpt-5");
        assert!(val["scope"].is_string());
        assert!(val["action"].is_string());

        let local = json!(crate::peer::resolve_slash_with("/he", 0, &commands));
        assert_eq!(local["line"], "/help");
        assert_eq!(local["name"], "help");
        assert_eq!(local["args"], "");
        assert_eq!(local["scope"], "Local");
        assert_eq!(local["action"], "Help");

        assert!(json!(crate::peer::resolve_slash_with("plain text", 0, &commands)).is_null());
    }

    #[test]
    fn prompt_view_json_contract_uses_pascal_variants_and_snake_fields() {
        use crate::ride::std_peer::view::{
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
                        label_i18n: std::collections::BTreeMap::new(),
                        running_label: None,
                        running_label_i18n: std::collections::BTreeMap::new(),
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
