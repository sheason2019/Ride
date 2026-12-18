//! Unified `ride-std::agent::api`, `agent-rpc`, and `agents` WS stream for `ride-std-agent`.

use super::agents::{self, Agents, CreateAgent};
use super::error::{AgentError, failure_with_status};
use super::media;
use super::store::{AgentRecord, AgentView};
use crate::model_cache;
use crate::ride::std_agent::api::{
    AgentChange, AgentMeta, AgentRpcRequest, AgentRpcResponse, AgentView as WireAgentView,
    ApiReply, ApiRequest, ApiResponse, CreateRequest, FieldPatch, GetRequest, MediaReadRequest,
    MediaWriteRequest, PostRequest, PutRequest,
};
use crate::ride::std_agent::events::Failure;
use crate::storage;
use base64::Engine;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;
use wit_bindgen::rt::async_support::spawn_local;

pub(crate) const AGENT_RPC: &str = "ghcr.io/sheason2019/ride-api/agent#rpc";
pub(crate) const AGENTS_STREAM: &str = "ghcr.io/sheason2019/ride-api/agent#agents";
const CHANGE_WINDOW: Duration = Duration::from_millis(200);

fn ok_response(reply: ApiReply) -> Vec<u8> {
    serde_json::to_vec(&ApiResponse::Ok(reply)).unwrap_or_default()
}

fn err_response(failure: Failure) -> Vec<u8> {
    serde_json::to_vec(&ApiResponse::Err(failure)).unwrap_or_default()
}

pub(crate) fn agent_meta(meta: &AgentRecord) -> AgentMeta {
    AgentMeta {
        id: meta.id.clone(),
        name: meta.name.clone(),
        model: meta.model.clone(),
        effort: meta.effort.clone(),
        created_at: meta.created_at.to_rfc3339(),
        parent_id: meta.parent_id.clone(),
        description: meta.description.clone(),
        avatar: meta.avatar.clone(),
        media_owner: meta.media_owner.clone(),
        subagent: meta.subagent,
        cached_spent: meta.cached_spent,
        last_active_at: meta.last_active_at.clone(),
    }
}

pub(crate) fn wire_view(view: AgentView) -> WireAgentView {
    let window = model_cache::context_window_of(view.meta.model.as_deref());
    WireAgentView {
        meta: agent_meta(&view.meta),
        status: view.status,
        seen_at: view.seen_at.to_rfc3339(),
        spent: view.spent,
        context: view.context,
        window,
        is_open: view.is_open,
    }
}

pub(crate) async fn handle_api(caller: &str, request: &[u8]) -> Vec<u8> {
    let request = match serde_json::from_slice::<ApiRequest>(request) {
        Ok(request) => request,
        Err(err) => {
            return err_response(failure_with_status(
                "usage",
                format!("the request did not read: {err}"),
                400,
            ));
        }
    };
    match answer(caller, request).await {
        Ok(reply) => ok_response(reply),
        Err(failure) => err_response(failure),
    }
}

pub(crate) async fn handle_rpc(peer: String, text: String) {
    let response = match serde_json::from_slice::<AgentRpcRequest>(text.as_bytes()) {
        Ok(req) => {
            let reply = answer("", req.request).await;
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
                response: ApiResponse::Err(failure_with_status(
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

type StreamKey = (String, String);

static STREAMS: LazyLock<RwLock<HashMap<StreamKey, Arc<PeerAgentsStream>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

struct PeerAgentsStream {
    key: StreamKey,
    abort: futures::future::AbortHandle,
}

impl PeerAgentsStream {
    fn open(channel: &str, peer: String) {
        let key = (channel.to_string(), peer);
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = streams.remove(&key) {
            old.abort.abort();
        }
        let (abort, reg) = futures::future::AbortHandle::new_pair();
        let held = Arc::new(Self {
            key: key.clone(),
            abort,
        });
        streams.insert(key, held.clone());
        drop(streams);
        drop(spawn_local(async move {
            let _ = futures::future::Abortable::new(held.serve(), reg).await;
        }));
    }

    async fn serve(self: Arc<Self>) {
        let (channel, peer) = &self.key;
        let mut frames = match ws_agents().await {
            Ok(stream) => stream,
            Err(failure) => {
                if let Ok(text) = error_frame(failure) {
                    crate::network::emit(channel, Some(peer), text).await;
                }
                self.retire_self();
                return;
            }
        };
        while let Some(text) = frames.next().await {
            if !crate::network::emit(channel, Some(peer), text).await {
                break;
            }
        }
        self.retire_self();
    }

    fn retire_self(&self) {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if streams
            .get(&self.key)
            .is_some_and(|held| std::ptr::eq(Arc::as_ptr(held), self))
        {
            streams.remove(&self.key);
        }
    }
}

pub(crate) fn open_agents_stream(peer: String) {
    PeerAgentsStream::open(AGENTS_STREAM, peer);
}

pub(crate) fn drop_peer_streams(peer: &str) {
    let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
    let keys: Vec<StreamKey> = streams.keys().filter(|k| k.1 == peer).cloned().collect();
    let taken: Vec<Arc<PeerAgentsStream>> = keys
        .into_iter()
        .filter_map(|k| streams.remove(&k))
        .collect();
    drop(streams);
    for old in taken {
        old.abort.abort();
    }
}

pub(crate) async fn retire() {
    let held: Vec<Arc<PeerAgentsStream>> = STREAMS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, s)| s)
        .collect();
    for stream in held {
        stream.abort.abort();
        let (channel, peer) = &stream.key;
        if let Ok(text) = error_frame(failure_with_status(
            "stream_gone",
            "the agent module was replaced; subscribe again",
            503,
        )) {
            crate::network::emit(channel, Some(peer), text).await;
        }
    }
}

fn error_frame(failure: Failure) -> Result<String, serde_json::Error> {
    serde_json::to_string(&serde_json::json!({
        "type": "error",
        "failure": failure,
    }))
}

async fn ws_agents() -> Result<BoxStream<'static, String>, Failure> {
    let reg = agents::get().map_err(|e| e.failure())?;
    let rx = reg.changes().subscribe();
    let views = reg.views().await.map_err(|e| e.failure())?;
    let visible: Vec<WireAgentView> = views
        .into_iter()
        .filter(|view| view.meta.parent_id.is_none() || view.is_open)
        .map(wire_view)
        .collect();
    let initial = serde_json::to_string(&AgentChange::Snapshot(visible)).ok();
    let updates = throttled(broadcast_stream(rx)).filter_map(move |id| {
        let reg = Arc::clone(&reg);
        async move { read_change(&reg, id).await }
    });
    Ok(futures::stream::iter(initial).chain(updates).boxed())
}

async fn read_change(reg: &Arc<Agents>, id: String) -> Option<String> {
    let change = match reg.view(&id, false).await {
        Ok(view) => {
            if view.meta.parent_id.is_some() && !view.is_open {
                return None;
            }
            AgentChange::Changed(wire_view(view))
        }
        Err(AgentError::Agent { code, .. }) if code == "unknown_agent" => AgentChange::Removed(id),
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

pub(crate) async fn answer(caller: &str, request: ApiRequest) -> Result<ApiReply, Failure> {
    let reg = agents::get().map_err(|e| e.failure())?;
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
                .map_err(|e| e.failure())?;
            Ok(ApiReply::View(wire_view(agents::cold_view_of(record))))
        }
        ApiRequest::Get(GetRequest { id, open }) => {
            let view = reg.view(&id, open).await.map_err(|e| e.failure())?;
            Ok(ApiReply::View(wire_view(view)))
        }
        ApiRequest::ListAgents => {
            let views = reg.views().await.map_err(|e| e.failure())?;
            Ok(ApiReply::Views(views.into_iter().map(wire_view).collect()))
        }
        ApiRequest::Put(req) => {
            let id = req.id.clone();
            put(&reg, req).await?;
            let view = reg.view(&id, false).await.map_err(|e| e.failure())?;
            Ok(ApiReply::View(wire_view(view)))
        }
        ApiRequest::Delete(id) => {
            let family = reg.delete_subtree(&id).await.map_err(|e| e.failure())?;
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
                .map_err(|e| e.failure())?;
            Ok(ApiReply::ItemId(item_id.to_string()))
        }
        ApiRequest::Interrupt(id) => {
            reg.interrupt(&id).await.map_err(|e| e.failure())?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Compact(id) => {
            reg.compact(&id).await.map_err(|e| e.failure())?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Withdraw(req) => {
            let entry = reg
                .withdraw(&req.agent_id, req.item_id.as_deref())
                .await
                .map_err(|e| e.failure())?;
            Ok(ApiReply::Withdrawn(entry))
        }
        ApiRequest::SendNow(req) => {
            reg.send_now(&req.agent_id, &req.item_id)
                .await
                .map_err(|e| e.failure())?;
            Ok(ApiReply::Done)
        }
        ApiRequest::MediaWrite(MediaWriteRequest {
            owner,
            relative,
            bytes_base64,
        }) => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(bytes_base64.as_bytes())
                .map_err(|err| {
                    failure_with_status("usage", format!("the bytes are not base64: {err}"), 400)
                })?;
            let owner = reg
                .media()
                .owner_of(&owner)
                .await
                .map_err(|e| e.failure())?;
            reg.media()
                .write(&owner, &relative, &bytes)
                .await
                .map_err(|e| e.failure())?;
            Ok(ApiReply::Done)
        }
        ApiRequest::MediaRead(req) => media_read(&reg, req).await,
        ApiRequest::ExportAgent(id) => {
            let bytes = super::bundle::export_agent(&id)
                .await
                .map_err(|e| e.failure())?;
            Ok(ApiReply::Bytes(
                base64::engine::general_purpose::STANDARD.encode(&bytes),
            ))
        }
        ApiRequest::ImportBundle(bytes_b64) => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&bytes_b64)
                .map_err(|err| {
                    failure_with_status("conversation", format!("conversation: {err}"), 400)
                })?;
            let summary = super::bundle::import_bundle(bytes)
                .await
                .map_err(|e| e.failure())?;
            Ok(ApiReply::Imported(summary))
        }
        ApiRequest::LastAnswer(id) => Ok(ApiReply::Text(storage::last_answer(&id).await?)),
        ApiRequest::Page(req) => Ok(ApiReply::Records(storage::page(req).await?)),
        ApiRequest::RecordById(req) => Ok(ApiReply::Entry(storage::record_by_id(req).await?)),
        ApiRequest::Search(req) => Ok(ApiReply::Records(storage::search(req).await?)),
        ApiRequest::ExtStateGet(key) => {
            Ok(ApiReply::Text(storage::ext_state_get(caller, key).await?))
        }
        ApiRequest::ExtStateSet(write) => {
            storage::ext_state_set(caller, write).await?;
            Ok(ApiReply::Done)
        }
    }
}

async fn media_read(
    reg: &Agents,
    MediaReadRequest { owner, relative }: MediaReadRequest,
) -> Result<ApiReply, Failure> {
    let relative = relative.trim_start_matches('/');
    media::check_relative(relative).map_err(|reason| failure_with_status("usage", reason, 400))?;
    let owner = reg
        .media()
        .owner_of(&owner)
        .await
        .map_err(|e| e.failure())?;
    let path = reg
        .media()
        .path(&owner, relative)
        .await
        .map_err(|e| e.failure())?;
    let meta = std::fs::metadata(&path).map_err(|err| media_io_failure(&err))?;
    if meta.len() > media::MAX_VIDEO_BYTES as u64 {
        return Err(failure_with_status(
            "too_large",
            "media file is too large",
            413,
        ));
    }
    let bytes = std::fs::read(&path).map_err(|err| media_io_failure(&err))?;
    Ok(ApiReply::Bytes(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
    ))
}

fn media_io_failure(err: &std::io::Error) -> Failure {
    if err.kind() == std::io::ErrorKind::NotFound {
        failure_with_status("not_found", "media file not found", 404)
    } else {
        failure_with_status("io", err.to_string(), 500)
    }
}

fn parse_extra(extra_json: Option<&str>) -> Result<Map<String, Value>, Failure> {
    let Some(raw) = extra_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Map::new());
    };
    serde_json::from_str(raw)
        .map_err(|err| failure_with_status("usage", format!("the extra did not read: {err}"), 400))
}

fn field_patch(patch: Option<FieldPatch>) -> Option<Option<String>> {
    patch.map(|p| match p {
        FieldPatch::Clear => None,
        FieldPatch::Set(v) => Some(v),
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
                return Err(failure_with_status("usage", "an agent needs a name", 400));
            }
            if let Some(other) = reg.named(name).await.map_err(|e| e.failure())?
                && other.id != id
            {
                return Err(failure_with_status(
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
    let resume_inbox = settled.as_ref().is_some_and(|(m, _)| m.is_some());
    let touches_row = next_name.is_some()
        || settled.is_some()
        || description_patch.is_some()
        || avatar.is_some()
        || media_owner_patch.is_some()
        || req.subagent.is_some();
    if touches_row {
        reg.update(&id, |row| {
            if let Some(name) = next_name {
                row.name = name;
            }
            if let Some((next_model, next_effort)) = settled {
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
        .map_err(|e| e.failure())?;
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
) -> Result<Option<(Option<String>, Option<String>)>, Failure> {
    if model.is_none() && effort.is_none() {
        return Ok(None);
    }
    let held = reg.record(id).await.map_err(|e| e.failure())?;
    let next_model = match &model {
        Some(given) => given.clone(),
        None => held.model.clone(),
    };
    let next_effort = match &effort {
        Some(Some(s)) if s.is_empty() => None,
        Some(given) => given.clone(),
        None if model.is_some() => None,
        None => held.effort.clone(),
    };
    model_cache::check_model_effort(next_model.as_deref(), next_effort.as_deref())
        .map_err(|e| e.failure())?;
    Ok(Some((next_model, next_effort)))
}

async fn check_asset(reg: &Agents, id: &str, handle: &str) -> Result<(), Failure> {
    let owner = reg.media().owner_of(id).await.map_err(|e| e.failure())?;
    reg.media()
        .read_handle(&owner, handle)
        .await
        .map(|_| ())
        .map_err(|err| {
            failure_with_status(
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
            failure_with_status(
                "usage",
                format!("unsupported avatar media type `{mt}`"),
                400,
            )
        })?;
    let owner = reg.media().owner_of(id).await.map_err(|e| e.failure())?;
    let relative = format!("avatars/{}.{extension}", Uuid::new_v4());
    reg.media()
        .write(&owner, &relative, &bytes)
        .await
        .map_err(|e| e.failure())?;
    Ok(format!("asset:{relative}"))
}

fn split_avatar(url: &str) -> Result<(&str, Vec<u8>), Failure> {
    let rest = url.strip_prefix("data:").ok_or_else(|| {
        failure_with_status(
            "usage",
            "an avatar must be a data URL or an `asset:<path>` handle",
            400,
        )
    })?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| failure_with_status("usage", "the avatar data URL has no comma", 400))?;
    let media_type = meta
        .strip_suffix(";base64")
        .ok_or_else(|| failure_with_status("usage", "the avatar data URL is not base64", 400))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|err| {
            failure_with_status("usage", format!("the avatar is not base64: {err}"), 400)
        })?;
    Ok((media_type, bytes))
}
