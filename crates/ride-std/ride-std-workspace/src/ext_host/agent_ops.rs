//! The controlled agent operations a zero-permission bundle may ask the core
//! to perform. Every one goes through the workspace that owns the files and
//! the documents; the bundle never opens either itself.

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;
use crate::workspace::InboxItem;
use crate::workspace::conversation::{Ending, wait_for_item};
use crate::workspace::store::AGENT;
use crate::workspace::store::model::agents::Model as AgentRow;
use ride_std_core::frame::{call_as, emit_event};
use ride_std_core::types::{AgentOpsRequest, AgentOpsResponse};
use serde_json::{Value, json};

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
use std::sync::Arc;

use crate::workspace::Ride;

fn fail(err: impl std::fmt::Display) -> BusError {
    BusError::internal(err.to_string())
}

/// The fixed operation set, each answered from the one workspace that owns
/// the agent rows and their conversations.
pub async fn agent_ops(request: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as::<AgentOpsRequest, AgentOpsResponse, _, _, BusError>(request, |request| async move {
        let workspace = crate::server::workspace()?;
        let value = match request {
            AgentOpsRequest::AgentProfileGet { .. } | AgentOpsRequest::AgentProfileSet { .. } => {
                profile(&workspace, request).await?
            }
            AgentOpsRequest::CreateSubAgent { .. } | AgentOpsRequest::ListDescendants { .. } => {
                agents(&workspace, request).await?
            }
            AgentOpsRequest::ReadHistoryPage { .. }
            | AgentOpsRequest::ReadRecord { .. }
            | AgentOpsRequest::SearchHistory { .. } => history(&workspace, request).await?,
            AgentOpsRequest::PostToAgent { .. } | AgentOpsRequest::WatchSubAgentFinish { .. } => {
                post_and_watch(&workspace, request).await?
            }
        };
        Ok(AgentOpsResponse { value })
    })
    .await
}

async fn profile(
    workspace: &Arc<Ride>,
    request: AgentOpsRequest,
) -> Result<Option<Value>, BusError> {
    match request {
        AgentOpsRequest::AgentProfileGet { agent_id } => {
            let home = workspace.agent_home(&agent_id).await.map_err(fail)?;
            let record: AgentRow = workspace
                .store
                .read(&home.join(AGENT))
                .await
                .map_err(fail)?
                .ok_or_else(|| BusError::new("not_found", "agent not found"))?;
            Ok(Some(json!({
                "name": record.name,
                "description": record.description,
                "avatar": record.avatar,
            })))
        }
        AgentOpsRequest::AgentProfileSet {
            agent_id,
            profile,
            avatar_image,
        } => {
            // The guest picked an image out of the history but cannot touch a
            // file: the core stores its bytes (or validates an asset handle)
            // under the agent's own media directory.
            let mut profile = profile;
            if let Some(handle) = avatar_image {
                let owner = workspace.media_owner(&agent_id).await.map_err(fail)?;
                let stored = if let Some(relative) = handle.strip_prefix("asset:") {
                    // An already-externalized image: read it back to prove the
                    // handle exists under this owner before accepting it.
                    workspace
                        .media_read(&owner, relative)
                        .await
                        .map_err(|err| {
                            BusError::new(
                                "not_found",
                                format!("avatar asset `{relative}` is not readable: {err}"),
                            )
                        })?;
                    handle
                } else {
                    let (media_type, bytes) = data_url(&handle).ok_or_else(|| {
                        BusError::new(
                            "invalid_request",
                            "avatar must be a data URL or an `asset:<path>` handle",
                        )
                    })?;
                    let ext = match media_type {
                        "image/png" => "png",
                        "image/jpeg" => "jpg",
                        "image/webp" => "webp",
                        "image/gif" => "gif",
                        _ => {
                            return Err(BusError::new(
                                "invalid_request",
                                format!("unsupported avatar media type `{media_type}`"),
                            ));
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
                        BusError::new(
                            "not_found",
                            format!("avatar asset `{relative}` is not readable: {err}"),
                        )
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
) -> Result<Option<Value>, BusError> {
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

async fn agents(
    workspace: &Arc<Ride>,
    request: AgentOpsRequest,
) -> Result<Option<Value>, BusError> {
    match request {
        AgentOpsRequest::CreateSubAgent { parent_id, name } => {
            let record = workspace
                .create_agent(&name.unwrap_or_default(), None, None, Some(&parent_id))
                .await
                .map_err(fail)?;
            Ok(Some(json!({ "agent_id": record.id, "name": record.name })))
        }
        AgentOpsRequest::ListDescendants { agent_id } => {
            let rows = workspace.agents().await.map_err(fail)?;
            let mut descendants = vec![agent_id.clone()];
            loop {
                let before = descendants.len();
                for row in &rows {
                    if let Some(parent) = &row.parent_id
                        && descendants.contains(parent)
                        && !descendants.contains(&row.id)
                    {
                        descendants.push(row.id.clone());
                    }
                }
                if descendants.len() == before {
                    break;
                }
            }
            descendants.retain(|id| id != &agent_id);
            Ok(Some(serde_json::to_value(descendants).map_err(fail)?))
        }
        _ => unreachable!("agents only handles agent operations"),
    }
}

async fn history(
    workspace: &Arc<Ride>,
    request: AgentOpsRequest,
) -> Result<Option<Value>, BusError> {
    match request {
        AgentOpsRequest::ReadHistoryPage {
            agent_id,
            before,
            limit,
        } => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let history = agent.history();
            let total = history.row_count();
            let end = before
                .and_then(|id| id.parse::<u128>().ok())
                .map(|v| v as usize)
                .unwrap_or(total);
            let start = end.saturating_sub(limit);
            let mut rows = Vec::new();
            for at in start..end {
                if let Some(record) = history.record_at(at) {
                    rows.push(ride_std_conversation::prompt::entry(&record));
                }
            }
            Ok(Some(serde_json::to_value(rows).map_err(fail)?))
        }
        AgentOpsRequest::ReadRecord { agent_id, id } => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let uuid = id
                .parse()
                .map_err(|_| BusError::new("invalid_request", "bad id"))?;
            let record = agent
                .history()
                .record_by_id(uuid)
                .map(|record| ride_std_conversation::prompt::entry(&record))
                .ok_or_else(|| BusError::new("not_found", "record not found"))?;
            Ok(Some(serde_json::to_value(record).map_err(fail)?))
        }
        AgentOpsRequest::SearchHistory {
            agent_id,
            query,
            limit,
        } => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let history = agent.history();
            let mut hits = Vec::new();
            for at in 0..history.row_count() {
                let Some(record) = history.record_at(at) else {
                    continue;
                };
                let entry = ride_std_conversation::prompt::entry(&record);
                if serde_json::to_string(&entry)
                    .unwrap_or_default()
                    .contains(&query)
                {
                    hits.push(entry);
                    if hits.len() >= limit {
                        break;
                    }
                }
            }
            Ok(Some(serde_json::to_value(hits).map_err(fail)?))
        }
        _ => unreachable!("history only handles history operations"),
    }
}

async fn post_and_watch(
    workspace: &Arc<Ride>,
    request: AgentOpsRequest,
) -> Result<Option<Value>, BusError> {
    match request {
        AgentOpsRequest::PostToAgent {
            agent_id,
            content,
            extra,
            notification,
        } => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let item = InboxItem::Prompt(content);
            let id = if notification {
                agent.notify(item, extra).await.map_err(fail)?
            } else {
                agent.send(item, extra).await.map_err(fail)?
            };
            Ok(Some(json!({ "item_id": id })))
        }
        AgentOpsRequest::WatchSubAgentFinish {
            agent_id,
            item_id,
            sink_channel,
        } => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let updates = agent.watch().await.map_err(fail)?;
            crate::platform::rt::spawn(async move {
                let ended = wait_for_item(updates, &item_id).await;
                let status = match ended {
                    Ok(Ending::Idle) => "idle",
                    Ok(Ending::Interrupted) => "interrupted",
                    Ok(Ending::Failed(_)) | Err(_) => "failed",
                };
                let _ = emit_event(
                    &sink_channel,
                    &json!({
                        "agent_id": agent_id,
                        "item_id": item_id,
                        "status": status,
                    }),
                    &Context::new(),
                )
                .await;
            });
            Ok(None)
        }
        _ => unreachable!("post_and_watch only handles post and watch"),
    }
}
