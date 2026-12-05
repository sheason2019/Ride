//! Serving `ride-std::agent::api`, `agent-rpc`, `agents` live stream,
//! `ride-std::core::agent-ops`, and media resolution/externalization hooks.

use crate::agents::{self, Agents, CreateAgent};
use crate::config::RideConfig;
use crate::error::RideError;
use crate::media;
use crate::ride::std_agent::agent::{
    MediaExternalizeRequest, MediaExternalizeResponse, MediaResolveRequest, MediaResolveResponse,
};
use crate::ride::std_agent::api::{
    AgentChange, AgentMeta, AgentRpcRequest, AgentRpcResponse, AgentView as WireAgentView,
    ApiReply, ApiRequest, ApiResponse, CreateRequest, FieldPatch, GetRequest, MediaReadRequest,
    MediaWriteRequest, PostRequest, PutRequest,
};
use crate::ride::std_agent::events::Failure;
use crate::store::AgentView;
use base64::Engine;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

pub(crate) const AGENT_RPC: &str = "agent-rpc";
pub(crate) const AGENTS_STREAM: &str = "agents";
const CHANGE_WINDOW: Duration = Duration::from_millis(200);

fn api_failure(code: impl Into<String>, message: impl Into<String>, status: u16) -> Failure {
    Failure {
        code: code.into(),
        message: message.into(),
        status: Some(status),
        detail: None,
    }
}

fn from_ride_err(err: &RideError) -> Failure {
    api_failure(err.code(), err.to_string(), err.status())
}

fn ok_response(reply: ApiReply) -> Vec<u8> {
    serde_json::to_vec(&ApiResponse::Ok(reply)).unwrap_or_default()
}

fn err_response(failure: Failure) -> Vec<u8> {
    serde_json::to_vec(&ApiResponse::Err(failure)).unwrap_or_default()
}

pub(crate) fn wire_view(view: AgentView, config: &RideConfig) -> WireAgentView {
    let meta = view.meta;
    let window = config.context_window_of(meta.model.as_deref());
    WireAgentView {
        meta: AgentMeta {
            id: meta.id,
            name: meta.name,
            model: meta.model,
            effort: meta.effort,
            created_at: meta.created_at.to_rfc3339(),
            parent_id: meta.parent_id,
            description: meta.description,
            avatar: meta.avatar,
            media_owner: meta.media_owner,
            subagent: meta.subagent,
            cached_spent: meta.cached_spent,
            last_active_at: meta.last_active_at,
        },
        status: view.status,
        seen_at: view.seen_at.to_rfc3339(),
        spent: view.spent,
        context: view.context,
        window,
        is_open: view.is_open,
    }
}

pub(crate) async fn handle_api(request: &[u8]) -> Vec<u8> {
    let request = match serde_json::from_slice::<ApiRequest>(request) {
        Ok(request) => request,
        Err(err) => {
            return err_response(api_failure(
                "usage",
                format!("the request did not read: {err}"),
                400,
            ));
        }
    };
    match answer(request).await {
        Ok(reply) => ok_response(reply),
        Err(failure) => err_response(failure),
    }
}

pub(crate) async fn handle_rpc(peer: String, text: String) {
    let response = match serde_json::from_slice::<AgentRpcRequest>(text.as_bytes()) {
        Ok(req) => {
            let reply = answer(req.request).await;
            AgentRpcResponse {
                id: req.id,
                response: match reply {
                    Ok(ok) => ApiResponse::Ok(ok),
                    Err(err) => ApiResponse::Err(err),
                },
            }
        }
        Err(err) => {
            let id = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("id")?.as_str().map(str::to_string))
                .unwrap_or_default();
            AgentRpcResponse {
                id,
                response: ApiResponse::Err(api_failure(
                    "usage",
                    format!("the request did not read: {err}"),
                    400,
                )),
            }
        }
    };
    if let Ok(frame) = serde_json::to_string(&response) {
        crate::network::emit(AGENT_RPC, Some(&peer), frame).await;
    }
}

pub(crate) async fn ws_agents() -> Result<BoxStream<'static, String>, Failure> {
    let reg = agents::get().map_err(|e| from_ride_err(&e))?;
    let rx = reg.changes().subscribe();
    let cfg = reg.config();
    let views = reg.views().await.map_err(|e| from_ride_err(&e))?;
    let visible: Vec<WireAgentView> = views
        .into_iter()
        .filter(|view| view.meta.parent_id.is_none() || view.is_open)
        .map(|view| wire_view(view, &cfg))
        .collect();
    let initial = serde_json::to_string(&AgentChange::Snapshot(visible)).ok();
    let updates = throttled(broadcast_stream(rx)).filter_map(move |id| {
        let reg = Arc::clone(&reg);
        async move { read_change(&reg, id).await }
    });
    let stream = futures::stream::iter(initial).chain(updates).boxed();
    Ok(stream)
}

async fn read_change(reg: &Arc<Agents>, id: String) -> Option<String> {
    let change = match reg.view(&id, false).await {
        Ok(view) => {
            if view.meta.parent_id.is_some() && !view.is_open {
                return None;
            }
            let cfg = reg.config();
            AgentChange::Changed(wire_view(view, &cfg))
        }
        Err(RideError::Agent { code, .. }) if code == "unknown_agent" => AgentChange::Removed(id),
        Err(err) => {
            eprintln!("warning: read agent {id}: {err}");
            return None;
        }
    };
    serde_json::to_string(&change).ok()
}

fn broadcast_stream(
    mut rx: tokio::sync::broadcast::Receiver<String>,
) -> impl futures::Stream<Item = String> + Send + 'static {
    async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(item) => yield item,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    }
}

fn throttled(
    changed: impl futures::Stream<Item = String> + Send + 'static,
) -> impl futures::Stream<Item = String> + Send + 'static {
    async_stream::stream! {
        let mut changed = std::pin::pin!(changed);
        let mut last_sent: HashMap<String, Instant> = HashMap::new();
        let mut pending: HashSet<String> = HashSet::new();
        loop {
            let due = pending.iter().map(|id| last_sent[id] + CHANGE_WINDOW).min();
            tokio::select! {
                id = changed.next() => {
                    let Some(id) = id else {
                        for id in std::mem::take(&mut pending) {
                            yield id;
                        }
                        break;
                    };
                    let now = Instant::now();
                    let cooled = last_sent
                        .get(&id)
                        .is_none_or(|at| now.duration_since(*at) >= CHANGE_WINDOW);
                    if cooled {
                        pending.remove(&id);
                        last_sent.insert(id.clone(), now);
                        yield id;
                    } else {
                        pending.insert(id);
                    }
                }
                _ = crate::network::sleep(
                    due.unwrap_or_else(Instant::now)
                        .saturating_duration_since(Instant::now()),
                ), if due.is_some() => {
                    let now = Instant::now();
                    for id in std::mem::take(&mut pending) {
                        last_sent.insert(id.clone(), now);
                        yield id;
                    }
                    last_sent.retain(|_, at| now.duration_since(*at) < CHANGE_WINDOW);
                }
            }
        }
    }
}

pub(crate) async fn answer(request: ApiRequest) -> Result<ApiReply, Failure> {
    let reg = agents::get().map_err(|e| from_ride_err(&e))?;
    let cfg = reg.config();
    match request {
        ApiRequest::Create(CreateRequest {
            name,
            model,
            effort,
            parent_id,
            media_owner,
            subagent,
        }) => {
            let record = reg
                .create(CreateAgent {
                    name: &name,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    parent_id: parent_id.as_deref(),
                    media_owner: media_owner.as_deref(),
                    subagent,
                })
                .await
                .map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::View(wire_view(
                agents::cold_view_of(record),
                &cfg,
            )))
        }
        ApiRequest::Get(GetRequest { id, open }) => {
            let view = reg.view(&id, open).await.map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::View(wire_view(view, &cfg)))
        }
        ApiRequest::ListAgents => {
            let views = reg.views().await.map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Views(
                views
                    .into_iter()
                    .map(|view| wire_view(view, &cfg))
                    .collect(),
            ))
        }
        ApiRequest::Put(req) => {
            let id = req.id.clone();
            put(&reg, req).await?;
            let view = reg.view(&id, false).await.map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::View(wire_view(view, &cfg)))
        }
        ApiRequest::Delete(id) => {
            let family = reg
                .delete_subtree(&id)
                .await
                .map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Deleted(family))
        }
        ApiRequest::Post(PostRequest {
            id,
            content,
            extra_json,
            notification,
        }) => {
            let extra = parse_extra(extra_json.as_deref())?;
            let item_id = reg
                .post(&id, content, extra, notification)
                .await
                .map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::ItemId(item_id.to_string()))
        }
        ApiRequest::Interrupt(id) => {
            reg.interrupt(&id).await.map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Compact(id) => {
            reg.compact(&id).await.map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Withdraw(id) => {
            let entry = reg.withdraw(&id).await.map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Withdrawn(entry))
        }
        ApiRequest::MediaDir(owner) => {
            let owner = reg
                .media()
                .owner_of(&owner)
                .await
                .map_err(|e| from_ride_err(&e))?;
            let dir = reg
                .media()
                .dir(&owner)
                .await
                .map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Path(dir.display().to_string()))
        }
        ApiRequest::MediaWrite(MediaWriteRequest {
            owner,
            relative,
            bytes_base64,
        }) => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(bytes_base64.as_bytes())
                .map_err(|err| {
                    api_failure("usage", format!("the bytes are not base64: {err}"), 400)
                })?;
            let owner = reg
                .media()
                .owner_of(&owner)
                .await
                .map_err(|e| from_ride_err(&e))?;
            reg.media()
                .write(&owner, &relative, &bytes)
                .await
                .map_err(|e| from_ride_err(&e))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::MediaRead(req) => media_read(&reg, req).await,
    }
}

async fn media_read(
    reg: &Agents,
    MediaReadRequest { owner, relative }: MediaReadRequest,
) -> Result<ApiReply, Failure> {
    let relative = relative.trim_start_matches('/');
    media::check_relative(relative).map_err(|reason| api_failure("usage", reason, 400))?;
    let owner = reg
        .media()
        .owner_of(&owner)
        .await
        .map_err(|e| from_ride_err(&e))?;
    let path = reg
        .media()
        .path(&owner, relative)
        .await
        .map_err(|e| from_ride_err(&e))?;
    let meta = std::fs::metadata(&path).map_err(|err| media_io_failure(&err))?;
    if meta.len() > media::MAX_VIDEO_BYTES as u64 {
        return Err(api_failure("too_large", "media file is too large", 413));
    }
    let bytes = std::fs::read(&path).map_err(|err| media_io_failure(&err))?;
    Ok(ApiReply::Bytes(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
    ))
}

fn media_io_failure(err: &std::io::Error) -> Failure {
    if err.kind() == std::io::ErrorKind::NotFound {
        api_failure("not_found", "media file not found", 404)
    } else {
        api_failure("io", err.to_string(), 500)
    }
}

fn parse_extra(extra_json: Option<&str>) -> Result<Map<String, Value>, Failure> {
    let Some(raw) = extra_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Map::new());
    };
    serde_json::from_str(raw)
        .map_err(|err| api_failure("usage", format!("the extra did not read: {err}"), 400))
}

fn field_patch(patch: Option<FieldPatch>) -> Option<Option<String>> {
    patch.map(|p| match p {
        FieldPatch::Clear => None,
        FieldPatch::Set(v) => Some(v),
    })
}

fn option_to_patch(opt: Option<Option<String>>) -> Option<FieldPatch> {
    opt.map(|inner| match inner {
        Some(v) => FieldPatch::Set(v),
        None => FieldPatch::Clear,
    })
}

async fn put(reg: &Arc<Agents>, req: PutRequest) -> Result<(), Failure> {
    let id = req.id;
    let model_patch = field_patch(req.model);
    let effort_patch = field_patch(req.effort);
    let description_patch = field_patch(req.description);
    let avatar_patch = field_patch(req.avatar);
    let media_owner_patch = field_patch(req.media_owner);
    let avatar = match req.avatar_data_url {
        Some(data_url) => Some(Some(store_avatar(reg, &id, &data_url).await?)),
        None => match avatar_patch {
            Some(Some(handle)) if handle.starts_with("asset:") => {
                check_asset(reg, &id, &handle).await?;
                Some(Some(handle))
            }
            other => other,
        },
    };
    let _naming = if req.name.is_some() {
        Some(reg.store().naming().await)
    } else {
        None
    };
    let next_name = match req.name.as_deref() {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err(api_failure("usage", "an agent needs a name", 400));
            }
            if let Some(other) = reg.named(name).await.map_err(|e| from_ride_err(&e))?
                && other.id != id
            {
                return Err(api_failure(
                    "agent_name_taken",
                    format!("agent name `{name}` is already taken"),
                    409,
                ));
            }
            Some(name.to_string())
        }
        None => None,
    };
    let settled = config_change(reg, &id, model_patch, effort_patch).await?;
    let resume_inbox = settled.as_ref().is_some_and(|(m, _, _)| m.is_some());
    let config_changed = settled.as_ref().is_some_and(|(_, _, changed)| *changed);
    let touches_row = next_name.is_some()
        || settled.is_some()
        || description_patch.is_some()
        || avatar.is_some()
        || media_owner_patch.is_some()
        || req.subagent.is_some();
    if touches_row {
        reg.update(&id, config_changed, |row| {
            if let Some(name) = next_name {
                row.name = name;
            }
            if let Some((next_model, next_effort, _)) = settled {
                row.model = next_model;
                row.effort = next_effort;
            }
            if let Some(description) = &description_patch {
                row.description = description.clone();
            }
            if let Some(avatar) = &avatar {
                row.avatar = avatar.clone();
            }
            if let Some(media_owner) = &media_owner_patch {
                row.media_owner = media_owner.clone();
            }
            if let Some(subagent) = req.subagent {
                row.subagent = subagent;
            }
            Ok(())
        })
        .await
        .map_err(|e| from_ride_err(&e))?;
    }
    if resume_inbox {
        reg.resume_inbox(&id).await;
    }
    Ok(())
}

async fn config_change(
    reg: &Agents,
    id: &str,
    model: Option<Option<String>>,
    effort: Option<Option<String>>,
) -> Result<Option<(Option<String>, Option<String>, bool)>, Failure> {
    if model.is_none() && effort.is_none() {
        return Ok(None);
    }
    let cfg = reg.config();
    let held = reg.record(id).await.map_err(|e| from_ride_err(&e))?;
    let next_model = match &model {
        Some(given) => given.clone(),
        None => held.model.clone(),
    };
    cfg.check_model(next_model.as_deref())
        .map_err(|e| from_ride_err(&e))?;
    let next_effort = match &effort {
        Some(Some(s)) if s.is_empty() => None,
        Some(given) => given.clone(),
        None if model.is_some() => None,
        None => held.effort.clone(),
    };
    cfg.check_effort(next_model.as_deref(), next_effort.as_deref())
        .map_err(|e| from_ride_err(&e))?;
    let changed = next_model != held.model || next_effort != held.effort;
    Ok(Some((next_model, next_effort, changed)))
}

async fn check_asset(reg: &Agents, id: &str, handle: &str) -> Result<(), Failure> {
    let owner = reg
        .media()
        .owner_of(id)
        .await
        .map_err(|e| from_ride_err(&e))?;
    reg.media()
        .read_handle(&owner, handle)
        .await
        .map(|_| ())
        .map_err(|err| {
            api_failure(
                "usage",
                format!("avatar asset `{handle}` is not readable: {err}"),
                400,
            )
        })
}

async fn store_avatar(reg: &Agents, id: &str, data_url: &str) -> Result<String, Failure> {
    let (mt, bytes) = split_avatar(data_url)?;
    let extension = media::media_extension(mt)
        .filter(|_| mt.starts_with("image/"))
        .ok_or_else(|| {
            api_failure(
                "usage",
                format!("unsupported avatar media type `{mt}`"),
                400,
            )
        })?;
    let owner = reg
        .media()
        .owner_of(id)
        .await
        .map_err(|e| from_ride_err(&e))?;
    let relative = format!("avatars/{}.{extension}", Uuid::new_v4());
    reg.media()
        .write(&owner, &relative, &bytes)
        .await
        .map_err(|e| from_ride_err(&e))?;
    Ok(format!("asset:{relative}"))
}

fn split_avatar(url: &str) -> Result<(&str, Vec<u8>), Failure> {
    let rest = url.strip_prefix("data:").ok_or_else(|| {
        api_failure(
            "usage",
            "an avatar must be a data URL or an `asset:<path>` handle",
            400,
        )
    })?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| api_failure("usage", "the avatar data URL has no comma", 400))?;
    let media_type = meta
        .strip_suffix(";base64")
        .ok_or_else(|| api_failure("usage", "the avatar data URL is not base64", 400))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|err| api_failure("usage", format!("the avatar is not base64: {err}"), 400))?;
    Ok((media_type, bytes))
}

pub(crate) async fn handle_resolve_media(request: &[u8]) -> Result<Vec<u8>, String> {
    let req: MediaResolveRequest =
        serde_json::from_slice(request).map_err(|err| err.to_string())?;
    let reg = agents::get().map_err(|e| e.to_string())?;
    let prompts = reg
        .media()
        .resolve_prompts(&req.agent_id, req.prompts, req.vision)
        .await;
    serde_json::to_vec(&MediaResolveResponse { prompts }).map_err(|e| e.to_string())
}

pub(crate) async fn handle_externalize_media(request: &[u8]) -> Result<Vec<u8>, String> {
    let req: MediaExternalizeRequest =
        serde_json::from_slice(request).map_err(|err| err.to_string())?;
    let reg = agents::get().map_err(|e| e.to_string())?;
    let blocks = reg
        .media()
        .externalize_decoded(&req.agent_id, req.blocks, Default::default())
        .await;
    serde_json::to_vec(&MediaExternalizeResponse { blocks }).map_err(|e| e.to_string())
}

pub(crate) async fn handle_agent_ops(request: &[u8]) -> Result<Vec<u8>, String> {
    use crate::ride::std_workspace::ext::{
        AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, PostToAgentOp, WatchSubAgentOp,
    };
    let request: AgentOpsRequest =
        serde_json::from_slice(request).map_err(|err| err.to_string())?;
    let reg = agents::get().map_err(|e| e.to_string())?;
    let value = match request {
        AgentOpsRequest::ReadHistoryPage(_) => {
            return Err("read_history_page must be handled by ride-std-persist".to_string());
        }
        AgentOpsRequest::AgentProfileGet(agent_id) => {
            let record = reg.record(&agent_id).await.map_err(|e| e.to_string())?;
            Some(serde_json::json!({
                "agent_id": record.id,
                "name": record.name,
                "description": record.description,
                "avatar": record.avatar,
            }))
        }
        AgentOpsRequest::AgentProfileSet(AgentProfileSetOp {
            agent_id,
            profile_json,
            avatar_image,
        }) => {
            let profile: Value = serde_json::from_str(&profile_json).map_err(|e| e.to_string())?;
            let (avatar_data_url, avatar) = match avatar_image.as_deref() {
                Some(handle) => {
                    let picked = AvatarHandle::classify(handle)?;
                    (picked.data_url, picked.avatar)
                }
                None => (
                    None,
                    profile
                        .get("avatar")
                        .map(|value| value.as_str().map(str::to_string)),
                ),
            };
            let name = profile
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            let description = profile
                .get("description")
                .map(|value| value.as_str().map(str::to_string));
            put(
                &reg,
                PutRequest {
                    id: agent_id,
                    name,
                    model: None,
                    effort: None,
                    description: option_to_patch(description),
                    avatar: option_to_patch(avatar),
                    avatar_data_url,
                    media_owner: None,
                    subagent: None,
                },
            )
            .await
            .map_err(|err| err.message)?;
            None
        }
        AgentOpsRequest::PostToAgent(PostToAgentOp {
            agent_id,
            content,
            extra_json,
            notification,
        }) => {
            let extra: Map<String, Value> =
                serde_json::from_str(&extra_json.unwrap_or_else(|| "{}".into()))
                    .map_err(|e| e.to_string())?;
            let id = reg
                .post(&agent_id, content, extra, notification)
                .await
                .map_err(|e| e.to_string())?;
            Some(serde_json::json!({ "item_id": id }))
        }
        AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
            agent_id,
            item_id,
            sink_channel,
        }) => {
            reg.watch_finish(&agent_id, &item_id, &sink_channel)
                .await
                .map_err(|e| e.to_string())?;
            None
        }
    };
    let response = AgentOpsResponse {
        value_json: value.map(|v| serde_json::to_string(&v).unwrap_or_default()),
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

#[derive(Debug, PartialEq, Eq)]
struct AvatarHandle {
    data_url: Option<String>,
    avatar: Option<Option<String>>,
}

impl AvatarHandle {
    fn classify(handle: &str) -> Result<Self, String> {
        if handle.starts_with("data:") {
            return Ok(Self {
                data_url: Some(handle.to_string()),
                avatar: None,
            });
        }
        if handle.starts_with("asset:") {
            return Ok(Self {
                data_url: None,
                avatar: Some(Some(handle.to_string())),
            });
        }
        Err("avatar must be a data URL or an `asset:<path>` handle".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_handle_classification_works() {
        let data = AvatarHandle::classify("data:image/png;base64,AAAA").expect("data url");
        assert_eq!(data.data_url.as_deref(), Some("data:image/png;base64,AAAA"));
        assert_eq!(data.avatar, None);
        let asset = AvatarHandle::classify("asset:avatars/x.png").expect("asset");
        assert_eq!(asset.data_url, None);
        assert_eq!(asset.avatar, Some(Some("asset:avatars/x.png".to_string())));
        for bad in ["http://example.com/a.png", "avatars/x.png", "", "file:/a"] {
            assert!(AvatarHandle::classify(bad).is_err());
        }
    }
}
