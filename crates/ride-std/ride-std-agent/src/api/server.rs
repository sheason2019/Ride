//! Every ask the workspace's gateway makes of the agents this instance holds,
//! answered from the rows and the documents themselves.
//!
//! A refusal keeps its own code and HTTP status — the gateway turns them into
//! the response a screen already switches on — so nothing here flattens a
//! failure into a string.

use super::{
    ApiFailure, ApiReply, ApiRequest, FieldPatch, MediaReadRequest, PROVIDERS, ProvidersResponse,
    PutRequest, err_response, ok_response, wire_view,
};
use crate::ride::std_agent::api::{CreateRequest, GetRequest, MediaWriteRequest, PostRequest};
use crate::store::StoreError;
use base64::Engine;
use serde_json::Value;
use uuid::Uuid;

/// Answers one request of `ride-std::agent::api`, as bytes to write under
/// `response`.
pub(crate) async fn handle(request: &[u8]) -> Vec<u8> {
    let request = match serde_json::from_slice::<ApiRequest>(request) {
        Ok(request) => request,
        Err(err) => {
            return err_response(ApiFailure::new(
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

pub(crate) async fn answer(request: ApiRequest) -> Result<ApiReply, ApiFailure> {
    let agents = crate::lifecycle::agents().ok_or_else(not_ready)?;
    if !matches!(request, ApiRequest::SetProviders(_)) {
        crate::lifecycle::ensure_providers().await;
    }
    let providers = agents.settings().providers();
    match request {
        ApiRequest::SetProviders(providers_json) => {
            let providers: Value = serde_json::from_str(&providers_json).map_err(|err| {
                ApiFailure::new("usage", format!("invalid providers json: {err}"), 400)
            })?;
            crate::lifecycle::set_providers(providers)
                .map_err(|message| ApiFailure::new("usage", message, 400))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Create(CreateRequest {
            name,
            model,
            effort,
            parent_id,
            media_owner,
            subagent,
        }) => {
            let record = agents
                .create(crate::agents::CreateAgent {
                    name: &name,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    parent_id: parent_id.as_deref(),
                    media_owner: media_owner.as_deref(),
                    subagent,
                })
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            let view = agents
                .cold_view(&record.id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::View(wire_view(view, &providers)))
        }
        ApiRequest::Get(GetRequest { id, open }) => {
            let view = agents
                .view(&id, open)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::View(wire_view(view, &providers)))
        }
        ApiRequest::ListAgents => {
            let views = agents
                .views()
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::Views(
                views
                    .into_iter()
                    .map(|view| wire_view(view, &providers))
                    .collect(),
            ))
        }
        ApiRequest::Put(req) => {
            let runtime = put(&agents, req).await?;
            let view = runtime
                .view()
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::View(wire_view(view, &providers)))
        }
        ApiRequest::Delete(id) => {
            let family = agents
                .delete_subtree(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::Deleted(family))
        }
        ApiRequest::Post(PostRequest {
            id,
            content,
            extra_json,
            notification,
            watch_sink,
        }) => {
            let extra = parse_extra(extra_json.as_deref())?;
            let item_id = agents
                .post(&id, content, extra, notification, watch_sink.as_deref())
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::ItemId(item_id.to_string()))
        }
        ApiRequest::Interrupt(id) => {
            agents
                .interrupt(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Compact(id) => {
            agents
                .compact(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::Withdraw(id) => {
            let entry = agents
                .withdraw(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::Withdrawn(entry))
        }
        ApiRequest::MediaDir(owner) => {
            let owner = agents
                .media()
                .owner_of(&owner)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            let dir = agents
                .media()
                .dir(&owner)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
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
                    ApiFailure::new("usage", format!("the bytes are not base64: {err}"), 400)
                })?;
            let owner = agents
                .media()
                .owner_of(&owner)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            agents
                .media()
                .write(&owner, &relative, &bytes)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(ApiReply::Done)
        }
        ApiRequest::MediaRead(req) => media_read(&agents, req).await,
    }
}

async fn media_read(
    agents: &crate::agents::Agents,
    MediaReadRequest { owner, relative }: MediaReadRequest,
) -> Result<ApiReply, ApiFailure> {
    let relative = relative.trim_start_matches('/');
    check_relative(relative).map_err(|reason| ApiFailure::new("usage", reason, 400))?;
    let owner = agents
        .media()
        .owner_of(&owner)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let path = agents
        .media()
        .path(&owner, relative)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let meta = std::fs::metadata(&path).map_err(|err| media_io_failure(&err))?;
    if meta.len() > crate::media::MAX_VIDEO_BYTES as u64 {
        return Err(ApiFailure::new("too_large", "media file is too large", 413));
    }
    let bytes = std::fs::read(&path).map_err(|err| media_io_failure(&err))?;
    Ok(ApiReply::Bytes(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
    ))
}

fn check_relative(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("a media path must name a file");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err("a media path must be relative");
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err("a media path must stay inside its owner");
        }
    }
    Ok(())
}

fn media_io_failure(err: &std::io::Error) -> ApiFailure {
    if err.kind() == std::io::ErrorKind::NotFound {
        ApiFailure::new("not_found", "media file not found", 404)
    } else {
        ApiFailure::new("io", err.to_string(), 500)
    }
}

fn not_ready() -> ApiFailure {
    ApiFailure::new("unavailable", "the agent module is not open", 503)
}

fn parse_extra(extra_json: Option<&str>) -> Result<crate::types_ext::Extra, ApiFailure> {
    let Some(raw) = extra_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(crate::types_ext::Extra::new());
    };
    serde_json::from_str(raw)
        .map_err(|err| ApiFailure::new("usage", format!("the extra did not read: {err}"), 400))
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

async fn put(
    agents: &std::sync::Arc<crate::agents::Agents>,
    req: PutRequest,
) -> Result<std::sync::Arc<crate::turn::AgentRuntime>, ApiFailure> {
    let id = req.id;
    let runtime = agents
        .agent_open(&id, false)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let model_patch = field_patch(req.model);
    let effort_patch = field_patch(req.effort);
    let description_patch = field_patch(req.description);
    let avatar_patch = field_patch(req.avatar);
    let media_owner_patch = field_patch(req.media_owner);
    // The avatar first: a data URL is written to the owner's media before the
    // row names it, and a handle already externalised is read back to prove it
    // names a file this owner holds — so a row never points at bytes that are
    // not there.
    let avatar = match req.avatar_data_url {
        Some(data_url) => Some(Some(store_avatar(agents, &id, &data_url).await?)),
        None => match avatar_patch {
            Some(Some(handle)) if handle.starts_with("asset:") => {
                check_asset(agents, &id, &handle).await?;
                Some(Some(handle))
            }
            other => other,
        },
    };
    // A rename is a naming decision: the look for a free name and the write are
    // one, so two renames cannot both take the same word.
    let _naming = if req.name.is_some() {
        Some(agents.store().naming().await)
    } else {
        None
    };
    let next_name = match req.name.as_deref() {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err(ApiFailure::new("usage", "an agent needs a name", 400));
            }
            if let Some(other) = agents
                .named(name)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?
                && other.id != id
            {
                return Err(ApiFailure::from_store(&StoreError::AgentNameTaken {
                    name: name.to_string(),
                }));
            }
            Some(name.to_string())
        }
        None => None,
    };
    let settled = config_change(&runtime, agents, model_patch, effort_patch).await?;
    let resume_inbox = settled.as_ref().is_some_and(|(m, _, _)| m.is_some());
    let config_changed = settled.as_ref().is_some_and(|(_, _, changed)| *changed);
    let touches_row = next_name.is_some()
        || settled.is_some()
        || description_patch.is_some()
        || avatar.is_some()
        || media_owner_patch.is_some()
        || req.subagent.is_some();
    if touches_row {
        runtime
            .update(config_changed, |row| {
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
            })
            .await
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    if resume_inbox {
        runtime.resume_inbox().await;
    }
    Ok(runtime)
}

/// The model and effort a `Put` settles the row on, validated against the
/// table before anything is written. `None` means the caller named neither, so
/// nothing about the config changes.
///
/// A model change clears the effort unless the same write names one: the effort
/// the old model accepted is not the new model's to accept, and carrying it
/// over would leave a row the table refuses.
async fn config_change(
    runtime: &crate::turn::AgentRuntime,
    agents: &std::sync::Arc<crate::agents::Agents>,
    model: Option<Option<String>>,
    effort: Option<Option<String>>,
) -> Result<Option<(Option<String>, Option<String>, bool)>, ApiFailure> {
    if model.is_none() && effort.is_none() {
        return Ok(None);
    }
    // A model and its effort are checked against the provider table, and a
    // swap's replacement holds none until it asks: the first `Put` after a hot
    // swap would otherwise refuse a model the config does hold.
    crate::lifecycle::ensure_providers().await;
    let held = runtime
        .record()
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let next_model = match &model {
        Some(given) => given.clone(),
        None => held.model.clone(),
    };
    if let Some(model) = next_model.as_deref() {
        agents
            .settings()
            .check_model(Some(model))
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    let next_effort = match &effort {
        Some(Some(s)) if s.is_empty() => None,
        Some(given) => given.clone(),
        None if model.is_some() => None,
        None => held.effort.clone(),
    };
    if let Some(name) = next_effort.as_deref() {
        agents
            .settings()
            .check_effort(next_model.as_deref(), Some(name))
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    let changed = next_model != held.model || next_effort != held.effort;
    Ok(Some((next_model, next_effort, changed)))
}

/// Reads `handle` back under the owner `id`'s media, so an avatar the row is
/// about to name is one that exists. A handle that names nothing is refused
/// rather than written: a broken picture a screen cannot load is worse than a
/// clear refusal at the write that asked for it.
async fn check_asset(
    agents: &std::sync::Arc<crate::agents::Agents>,
    id: &str,
    handle: &str,
) -> Result<(), ApiFailure> {
    let owner = agents
        .media()
        .owner_of(id)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    agents
        .media()
        .read_handle(&owner, handle)
        .await
        .map(|_| ())
        .map_err(|err| {
            ApiFailure::new(
                "usage",
                format!("avatar asset `{handle}` is not readable: {err}"),
                400,
            )
        })
}

/// The `asset:` handle an avatar data URL becomes: the bytes land in the
/// owner's media under a fresh name, and the row names them.
async fn store_avatar(
    agents: &std::sync::Arc<crate::agents::Agents>,
    id: &str,
    data_url: &str,
) -> Result<String, ApiFailure> {
    let (media_type, bytes) = split_avatar(data_url)?;
    let extension = crate::media::media_extension(media_type)
        .filter(|_| media_type.starts_with("image/"))
        .ok_or_else(|| {
            ApiFailure::new(
                "usage",
                format!("unsupported avatar media type `{media_type}`"),
                400,
            )
        })?;
    let owner = agents
        .media()
        .owner_of(id)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let relative = format!("avatars/{}.{extension}", Uuid::new_v4());
    agents
        .media()
        .write(&owner, &relative, &bytes)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    Ok(format!("asset:{relative}"))
}

/// The media type and bytes of a base64 data URL.
fn split_avatar(url: &str) -> Result<(&str, Vec<u8>), ApiFailure> {
    let rest = url.strip_prefix("data:").ok_or_else(|| {
        ApiFailure::new(
            "usage",
            "an avatar must be a data URL or an `asset:<path>` handle",
            400,
        )
    })?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| ApiFailure::new("usage", "the avatar data URL has no comma", 400))?;
    let media_type = meta
        .strip_suffix(";base64")
        .ok_or_else(|| ApiFailure::new("usage", "the avatar data URL is not base64", 400))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|err| ApiFailure::new("usage", format!("the avatar is not base64: {err}"), 400))?;
    Ok((media_type, bytes))
}

/// The providers the workspace holds, asked for when nothing has pushed them
/// yet: what a cold boot or a freshly swapped instance needs before it can
/// resolve a model.
pub(crate) async fn fetch_providers() {
    let Ok(Some(reply)) = crate::network::call(PROVIDERS, b"{}").await else {
        return;
    };
    let Ok(response) = serde_json::from_slice::<ProvidersResponse>(&reply) else {
        return;
    };
    if let Some(providers_json) = response.providers_json
        && let Ok(providers) = serde_json::from_str(&providers_json)
        && let Err(err) = crate::lifecycle::set_providers(providers)
    {
        eprintln!("warning: the providers were not read: {err}");
    }
}

/// Handles `ride-std::core::agent-ops` directly in `ride-std-agent`.
pub(crate) async fn handle_agent_ops(request: &[u8]) -> Result<Vec<u8>, String> {
    use crate::ride::std_workspace::ext::{
        AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, PostToAgentOp, ReadHistoryPageOp,
        WatchSubAgentOp,
    };
    let request: AgentOpsRequest =
        serde_json::from_slice(request).map_err(|err| err.to_string())?;
    let agents = crate::lifecycle::agents().ok_or_else(|| "agent module not ready".to_string())?;
    let value = match request {
        AgentOpsRequest::ReadHistoryPage(ReadHistoryPageOp {
            agent_id,
            before,
            limit,
        }) => {
            if let Some(id) = before.as_deref()
                && id.parse::<Uuid>().is_err()
            {
                return Err("before must be a record id".to_string());
            }
            let records = crate::persist::history_page(&agent_id, before.as_deref(), limit)
                .await
                .map_err(|e| e.to_string())?;
            Some(serde_json::to_value(&records).map_err(|e| e.to_string())?)
        }
        AgentOpsRequest::AgentProfileGet(agent_id) => {
            let record = agents.record(&agent_id).await.map_err(|e| e.to_string())?;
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
                &agents,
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
            let extra: crate::types_ext::Extra =
                serde_json::from_str(&extra_json.unwrap_or_else(|| "{}".into()))
                    .map_err(|e| e.to_string())?;
            let id = agents
                .post(&agent_id, content, extra, notification, None)
                .await
                .map_err(|e| e.to_string())?;
            Some(serde_json::json!({ "item_id": id }))
        }
        AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
            agent_id,
            item_id,
            sink_channel,
        }) => {
            agents
                .watch_finish(&agent_id, &item_id, &sink_channel)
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
    fn a_data_url_is_bytes_to_store() {
        let picked = AvatarHandle::classify("data:image/png;base64,AAAA").expect("a data URL");
        assert_eq!(
            picked.data_url.as_deref(),
            Some("data:image/png;base64,AAAA")
        );
        assert_eq!(picked.avatar, None, "nothing is named until the bytes land");
    }

    #[test]
    fn an_asset_handle_is_named_on_the_row() {
        let picked = AvatarHandle::classify("asset:avatars/x.png").expect("an asset handle");
        assert_eq!(picked.data_url, None, "there are no bytes to write");
        assert_eq!(
            picked.avatar,
            Some(Some("asset:avatars/x.png".to_string())),
            "the handle is the value the row takes"
        );
    }

    #[test]
    fn any_other_scheme_is_refused() {
        for bad in ["http://example.com/a.png", "avatars/x.png", "", "file:/a"] {
            let error = AvatarHandle::classify(bad).expect_err("a foreign scheme is refused");
            assert!(
                error.contains("data URL") && error.contains("asset:"),
                "the refusal names both shapes: {error}"
            );
        }
    }
}
