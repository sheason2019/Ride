//! The controlled agent operations a zero-permission bundle may ask the core
//! to perform. Every one goes through the workspace that owns the files and
//! the documents; the bundle never opens either itself.

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::{
    AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, MediaStoreOp, PostToAgentOp,
    ReadHistoryPageOp, WatchSubAgentOp,
};
use crate::workspace::store::AGENT;
use crate::workspace::store::model::agents::Model as AgentRow;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::workspace::Ride;

/// The media type and bytes of a base64 data URL, as the persona tool sends
/// when it picks an image out of a conversation.
fn data_url(url: &str) -> Option<(&str, Vec<u8>)> {
    use base64::Engine;
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    Some((
        media_type,
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?,
    ))
}

fn fail(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// The remaining operation set, each answered from the one workspace that owns
/// the agent rows and their conversations. The tools the workspace owns call
/// its functions directly; only what another bundle still asks for crosses
/// this bus.
pub async fn agent_ops(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: AgentOpsRequest =
        serde_json::from_slice(&request).map_err(|err| err.to_string())?;
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let value = match request {
        AgentOpsRequest::MediaRoot(_)
        | AgentOpsRequest::MediaStore(_)
        | AgentOpsRequest::AgentProfileGet(_)
        | AgentOpsRequest::AgentProfileSet(_) => profile(&workspace, request).await?,
        AgentOpsRequest::ReadHistoryPage(ReadHistoryPageOp {
            agent_id,
            before,
            limit,
        }) => {
            // The same cursor the `audit` tool uses: a record id, not an
            // index. A malformed id refuses instead of silently starting over.
            let before = before
                .map(|id| {
                    id.parse()
                        .map_err(|_| "before must be a record id".to_string())
                })
                .transpose()?;
            let page = workspace
                .history_page(&agent_id, before, limit)
                .await
                .map_err(fail)?;
            Some(serde_json::to_value(page).map_err(fail)?)
        }
        AgentOpsRequest::PostToAgent(PostToAgentOp {
            agent_id,
            content,
            extra_json,
            notification,
        }) => {
            let extra: ride_std_conversation::types_ext::Extra =
                serde_json::from_str(&extra_json.unwrap_or_else(|| "{}".into())).map_err(fail)?;
            let id = workspace
                .post(&agent_id, content, extra, notification)
                .await
                .map_err(fail)?;
            Some(json!({ "item_id": id }))
        }
        AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
            agent_id,
            item_id,
            sink_channel,
        }) => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let updates = agent.watch().await.map_err(fail)?;
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                // Keep the runtime alive for the whole wait: dropping it here
                // would unload the very agent whose ending we are watching.
                let finish = workspace.watched_finish(agent, updates, &item_id).await;
                let frame = json!({
                    "agent_id": agent_id,
                    "item_id": item_id,
                    "status": finish.status,
                    "answer": finish.answer,
                    "error": finish.error,
                });
                // A callback goes out on its own context: writing it onto the
                // inbound one would overwrite the frame this listener arrived
                // with. The `callback` mark keeps it routed to the stream's
                // owner even across a swap.
                if let Ok(frame) = serde_json::to_vec(&frame) {
                    let out = Context::new();
                    out.set_value("frame", &frame);
                    out.set_value("callback", b"1".as_slice());
                    let _ = crate::ride::kernel::ride_network_host::emit(sink_channel, &out).await;
                }
            }));
            None
        }
    };
    let response = AgentOpsResponse {
        value_json: value.map(|v| serde_json::to_string(&v).unwrap_or_default()),
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

async fn profile(workspace: &Arc<Ride>, request: AgentOpsRequest) -> Result<Option<Value>, String> {
    match request {
        AgentOpsRequest::MediaRoot(agent_id) => {
            let owner = workspace.media_owner(&agent_id).await.map_err(fail)?;
            let root = workspace.media_dir(&owner).await.map_err(fail)?;
            Ok(Some(json!({ "root": root.display().to_string() })))
        }
        AgentOpsRequest::MediaStore(MediaStoreOp {
            agent_id,
            relative,
            bytes,
        }) => {
            let relative =
                relative.unwrap_or_else(|| ride_std_conversation::media::content_path(&bytes));
            if !ride_std_conversation::media::is_safe_relative(&relative) {
                return Err("unsafe media path".to_string());
            }
            let owner = workspace.media_owner(&agent_id).await.map_err(fail)?;
            workspace
                .media_write(&owner, &relative, &bytes)
                .await
                .map_err(fail)?;
            Ok(Some(json!({ "asset": format!("asset:{relative}") })))
        }
        AgentOpsRequest::AgentProfileGet(agent_id) => {
            let home = workspace.agent_home(&agent_id).await.map_err(fail)?;
            let record: AgentRow = workspace
                .store
                .read(&home.join(AGENT))
                .await
                .map_err(fail)?
                .ok_or_else(|| "agent not found".to_string())?;
            let top = workspace.top_agent_id(&agent_id).await.map_err(fail)?;
            Ok(Some(json!({
                "agent_id": record.id,
                "name": record.name,
                "description": record.description,
                "avatar": record.avatar,
                "parent_id": record.parent_id,
                "top_agent_id": top,
            })))
        }
        AgentOpsRequest::AgentProfileSet(AgentProfileSetOp {
            agent_id,
            profile_json,
            avatar_image,
        }) => {
            let mut profile: Value = serde_json::from_str(&profile_json).map_err(fail)?;
            // The guest picked an image out of the history but cannot touch a
            // file: the core stores its bytes (or validates an asset handle)
            // under the agent's own media directory.
            if let Some(handle) = avatar_image {
                let owner = workspace.media_owner(&agent_id).await.map_err(fail)?;
                let stored = if let Some(relative) = handle.strip_prefix("asset:") {
                    // An already-externalized image: read it back to prove the
                    // handle exists under this owner before accepting it.
                    workspace
                        .media_read(&owner, relative)
                        .await
                        .map_err(|err| {
                            format!("avatar asset `{relative}` is not readable: {err}").to_string()
                        })?;
                    handle
                } else {
                    let (media_type, bytes) = data_url(&handle).ok_or_else(|| {
                        "avatar must be a data URL or an `asset:<path>` handle".to_string()
                    })?;
                    let ext = match media_type {
                        "image/png" => "png",
                        "image/jpeg" => "jpg",
                        "image/webp" => "webp",
                        "image/gif" => "gif",
                        _ => {
                            return Err(
                                format!("unsupported avatar media type `{media_type}`").to_string()
                            );
                        }
                    };
                    let relative = format!("avatars/{}.{ext}", uuid::Uuid::new_v4());
                    workspace
                        .media_write(&owner, &relative, &bytes)
                        .await
                        .map_err(fail)?;
                    format!("asset:{relative}")
                };
                if let Some(map) = profile.as_object_mut() {
                    map.insert("avatar".into(), Value::String(stored));
                }
            } else if let Some(handle) = profile.get("avatar").and_then(Value::as_str)
                && let Some(relative) = handle.strip_prefix("asset:")
            {
                // A bare `avatar_asset` from the guest: validate it too.
                let owner = workspace.media_owner(&agent_id).await.map_err(fail)?;
                workspace
                    .media_read(&owner, relative)
                    .await
                    .map_err(|err| {
                        format!("avatar asset `{relative}` is not readable: {err}").to_string()
                    })?;
            }
            write_profile(workspace, agent_id, profile).await
        }
        _ => unreachable!("profile only handles profile operations"),
    }
}

async fn write_profile(
    workspace: &Arc<Ride>,
    agent_id: String,
    profile: Value,
) -> Result<Option<Value>, String> {
    let home = workspace.agent_home(&agent_id).await.map_err(fail)?;
    workspace
        .store
        .modify(&home.join(AGENT), |record: &mut AgentRow| {
            if let Some(name) = profile.get("name").and_then(Value::as_str) {
                record.name = name.to_string();
            }
            if let Some(description) = profile.get("description") {
                record.description = description.as_str().map(str::to_string);
            }
            if let Some(avatar) = profile.get("avatar") {
                record.avatar = avatar.as_str().map(str::to_string);
            }
            Ok(())
        })
        .await
        .map_err(fail)?;
    let _ = workspace.changes.send(agent_id);
    Ok(None)
}
