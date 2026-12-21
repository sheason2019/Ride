//! Unified `ride-std::agent::api` and coalesced `#agents/live` publisher for `ride-std-agent`.

use super::agents::{self, Agents, CreateAgent};
use super::error::{AgentError, failure_with_status};
use super::media;
use super::store::{AgentRecord, AgentView};
use crate::model_cache;
use crate::ride::kernel::bus::{self, CongestionControl, Priority, PublishOptions, PublishTarget};
use crate::ride::std_agent::api::{
    AgentChange, AgentMeta, AgentView as WireAgentView, ApiReply, ApiRequest, ApiResponse,
    CreateRequest, FieldPatch, GetRequest, PostRequest, PutRequest,
};
use crate::ride::std_agent::events::Failure;
use crate::storage;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;

pub(crate) const AGENTS_LIVE_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#agents/live";
pub(crate) const MEDIA_WRITE_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#media/write";
pub(crate) const MEDIA_READ_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#media/read";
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
        group: meta.group.clone(),
        description: meta.description.clone(),
        avatar: meta.avatar.clone(),
        extra_json: meta.extra_json.clone(),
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

pub(crate) fn spawn_agents_publisher() {
    let Ok(reg) = agents::get() else {
        return;
    };
    let rx = reg.changes().subscribe();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut updates = std::pin::pin!(throttled(broadcast_stream(rx)));
        while let Some(id) = updates.next().await {
            if let Some(bytes) = read_change(&reg, id).await {
                let _ = bus::publish(
                    AGENTS_LIVE_CHANNEL.to_string(),
                    bytes,
                    PublishOptions {
                        target: PublishTarget::Broadcast,
                        ordering_key: None,
                        congestion: CongestionControl::Block,
                        priority: Priority::InteractiveLow,
                        express: false,
                    },
                )
                .await;
            }
        }
    }));
}

async fn read_change(reg: &Arc<Agents>, id: String) -> Option<Vec<u8>> {
    let change = match reg.view(&id, false).await {
        Ok(view) => AgentChange::Changed(wire_view(view)),
        Err(AgentError::Agent { code, .. }) if code == "unknown_agent" => AgentChange::Removed(id),
        Err(err) => {
            eprintln!("warning: read agent {id}: {err}");
            return None;
        }
    };
    serde_json::to_vec(&change).ok()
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
                _ = crate::sleep(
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
            group,
            extra_json,
        }) => {
            let record = reg
                .create(CreateAgent {
                    name: &name,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    group: group.as_deref(),
                    extra_json: extra_json.as_deref(),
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
            reg.delete(&id).await.map_err(|e| e.failure())?;
            Ok(ApiReply::Deleted(id))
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

#[derive(Debug, Serialize, Deserialize)]
struct MediaTarget {
    owner: String,
    relative: String,
}

fn decode_media_write_frame(payload: &[u8]) -> Result<(MediaTarget, &[u8]), Failure> {
    let bad = |msg: String| failure_with_status("usage", msg, 400);
    if payload.len() < 4 {
        return Err(bad("media write frame missing length header".into()));
    }
    let header_len = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    let body_start = 4usize
        .checked_add(header_len)
        .filter(|&end| end <= payload.len())
        .ok_or_else(|| bad("media write header length out of bounds".into()))?;
    let target: MediaTarget = serde_json::from_slice(&payload[4..body_start])
        .map_err(|err| bad(format!("invalid media write header: {err}")))?;
    Ok((target, &payload[body_start..]))
}

pub(crate) async fn handle_media_write(payload: &[u8]) -> Vec<u8> {
    let res: Result<(), Failure> = async {
        let (target, bytes) = decode_media_write_frame(payload)?;
        let reg = agents::get().map_err(|e| e.failure())?;
        reg.media()
            .write(&target.owner, &target.relative, bytes)
            .await
            .map_err(|e| e.failure())
    }
    .await;
    serde_json::to_vec(&res).unwrap_or_default()
}

fn encode_media_read_err(failure: &Failure) -> Vec<u8> {
    let json = serde_json::to_vec(failure).unwrap_or_default();
    let mut out = Vec::with_capacity(1 + json.len());
    out.push(0x01);
    out.extend_from_slice(&json);
    out
}

pub(crate) async fn handle_media_read(payload: &[u8]) -> Vec<u8> {
    let res: Result<Vec<u8>, Failure> = async {
        let target: MediaTarget = serde_json::from_slice(payload).map_err(|err| {
            failure_with_status("usage", format!("invalid media read request: {err}"), 400)
        })?;
        let reg = agents::get().map_err(|e| e.failure())?;
        let relative = target.relative.trim_start_matches('/');
        media::check_relative(relative)
            .map_err(|reason| failure_with_status("usage", reason, 400))?;
        let path = reg
            .media()
            .path(&target.owner, relative)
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
        std::fs::read(&path).map_err(|err| media_io_failure(&err))
    }
    .await;
    match res {
        Ok(bytes) => {
            let mut out = Vec::with_capacity(1 + bytes.len());
            out.push(0x00);
            out.extend_from_slice(&bytes);
            out
        }
        Err(failure) => encode_media_read_err(&failure),
    }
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
    let group_patch = field_patch(req.group);
    let extra_json_patch = field_patch(req.extra_json);
    let avatar = match avatar_patch {
        Some(Some(handle)) if handle.starts_with("asset:") => {
            check_asset(reg, &id, &handle).await?;
            Some(Some(handle))
        }
        other => other,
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
        || group_patch.is_some()
        || extra_json_patch.is_some();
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
            if let Some(group) = &group_patch {
                row.group = group.clone();
            }
            if let Some(extra_json) = &extra_json_patch {
                row.extra_json = extra_json.clone();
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
    reg.media()
        .read_handle(id, handle)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_media_write_and_read_error_frames_roundtrip() {
        let header = serde_json::to_vec(&MediaTarget {
            owner: "agent-1".into(),
            relative: "images/a.png".into(),
        })
        .unwrap();
        let mut frame = Vec::new();
        frame.extend_from_slice(&(header.len() as u32).to_be_bytes());
        frame.extend_from_slice(&header);
        frame.extend_from_slice(b"raw-img");

        let (target, bytes) = decode_media_write_frame(&frame).unwrap();
        assert_eq!(target.owner, "agent-1");
        assert_eq!(target.relative, "images/a.png");
        assert_eq!(bytes, b"raw-img");

        assert_eq!(
            decode_media_write_frame(&[0, 1]).unwrap_err().status,
            Some(400)
        );
        assert_eq!(
            decode_media_write_frame(&[0, 0, 0, 99, b'{'])
                .unwrap_err()
                .status,
            Some(400)
        );

        let err_frame = encode_media_read_err(&failure_with_status("not_found", "missing", 404));
        assert_eq!(err_frame[0], 0x01);
        let decoded: Failure = serde_json::from_slice(&err_frame[1..]).unwrap();
        assert_eq!(decoded.status, Some(404));
        assert_eq!(decoded.message, "missing");
    }
}
