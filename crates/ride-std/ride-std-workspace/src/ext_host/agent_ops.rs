//! The controlled agent operations a zero-permission bundle may ask the core
//! to perform. Every one goes through the workspace that owns the files and
//! the documents; the bundle never opens either itself.

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_protocol::ext::{
    AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, CreateSubAgentOp, MediaStoreOp,
    PostToAgentOp, ReadHistoryPageOp, ReadRecordOp, SearchHistoryOp, WatchSubAgentOp,
};
use crate::workspace::InboxItem;
use crate::workspace::conversation::{Ending, wait_for_item};
use crate::workspace::store::AGENT;
use crate::workspace::store::model::agents::Model as AgentRow;
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, Role};
use ride_std_conversation::{Prompt, State};
use ride_std_core::frame::{call_as, emit_event};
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
            AgentOpsRequest::MediaRoot(_)
            | AgentOpsRequest::MediaStore(_)
            | AgentOpsRequest::AgentProfileGet(_)
            | AgentOpsRequest::AgentProfileSet(_) => profile(&workspace, request).await?,
            AgentOpsRequest::CreateSubAgent(_) | AgentOpsRequest::ListDescendants(_) => {
                agents(&workspace, request).await?
            }
            AgentOpsRequest::ReadHistoryPage(_)
            | AgentOpsRequest::ReadRecord(_)
            | AgentOpsRequest::SearchHistory(_) => history(&workspace, request).await?,
            AgentOpsRequest::PostToAgent(_) | AgentOpsRequest::WatchSubAgentFinish(_) => {
                post_and_watch(&workspace, request).await?
            }
        };
        Ok(AgentOpsResponse {
            value_json: value.map(|v| serde_json::to_string(&v).unwrap_or_default()),
        })
    })
    .await
}

async fn profile(
    workspace: &Arc<Ride>,
    request: AgentOpsRequest,
) -> Result<Option<Value>, BusError> {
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
                return Err(BusError::new("invalid_request", "unsafe media path"));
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
                .ok_or_else(|| BusError::new("not_found", "agent not found"))?;
            let top = {
                let mut id = agent_id.clone();
                let mut seen = std::collections::HashSet::new();
                loop {
                    if !seen.insert(id.clone()) {
                        break;
                    }
                    let Some(parent) = workspace.agent_record(&id).await.map_err(fail)?.parent_id
                    else {
                        break;
                    };
                    id = parent;
                }
                id
            };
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
        AgentOpsRequest::CreateSubAgent(CreateSubAgentOp {
            parent_id,
            name,
            model,
        }) => {
            let inherited;
            let model = match model {
                Some(model) => Some(model),
                None => {
                    inherited = workspace
                        .agent_record(&parent_id)
                        .await
                        .map_err(fail)?
                        .model;
                    inherited
                }
            };
            let record = workspace
                .create_agent(
                    &name.unwrap_or_default(),
                    model.as_deref(),
                    None,
                    Some(&parent_id),
                )
                .await
                .map_err(fail)?;
            Ok(Some(json!({ "agent_id": record.id, "name": record.name })))
        }
        AgentOpsRequest::ListDescendants(agent_id) => {
            let all = workspace.agents().await.map_err(fail)?;
            let mut descendants = vec![agent_id.clone()];
            loop {
                let before = descendants.len();
                for row in &all {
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
            // Only resident agents have live status; waking every sleeping
            // child would load its whole snapshot just to answer a listing.
            let opened = workspace.opened().await;
            let mut rows = Vec::new();
            for id in descendants {
                let record = all.iter().find(|row| row.id == id);
                let live = opened.iter().find(|agent| agent.id() == id);
                rows.push(json!({
                    "agent_id": id,
                    "name": record.map(|row| row.name.clone()).unwrap_or_default(),
                    "description": record.and_then(|row| row.description.clone()),
                    "status": live
                        .map(|agent| ride_std_conversation::status::status_value(&agent.status()))
                        .unwrap_or_else(|| {
                            ride_std_conversation::status::status_value(
                                &crate::workspace::engine::Status::Idle,
                            )
                        }),
                    "seen_at": match live {
                        Some(agent) => agent.last_active().await.ok().flatten(),
                        None => record
                            .and_then(|row| row.last_active_at.as_deref())
                            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                            .map(|at| at.with_timezone(&chrono::Utc)),
                    },
                }));
            }
            Ok(Some(serde_json::to_value(rows).map_err(fail)?))
        }
        _ => unreachable!("agents only handles agent operations"),
    }
}

async fn history(
    workspace: &Arc<Ride>,
    request: AgentOpsRequest,
) -> Result<Option<Value>, BusError> {
    match request {
        AgentOpsRequest::ReadHistoryPage(ReadHistoryPageOp {
            agent_id,
            before,
            limit,
        }) => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let history = agent.history();
            // The same cursor the `audit` tool uses: a record id, not an
            // index. A malformed id refuses instead of silently starting over.
            let cursor =
                match before {
                    Some(id) => Some(id.parse().map_err(|_| {
                        BusError::new("invalid_request", "before must be a record id")
                    })?),
                    None => None,
                };
            let page = history
                .page(cursor, limit)
                .await
                .map_err(fail)?
                .into_iter()
                // Every history operation speaks the same Entry shape: id,
                // at, body, state. Serialising the store's Model here left
                // this one operation with `prompt`/`created_at` instead, and
                // the extension readers saw no `body` or `at` at all.
                .map(|record| {
                    serde_json::to_value(ride_std_conversation::prompt::entry(&record))
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>();
            Ok(Some(serde_json::to_value(page).map_err(fail)?))
        }
        AgentOpsRequest::ReadRecord(ReadRecordOp { agent_id, id }) => {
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
        AgentOpsRequest::SearchHistory(SearchHistoryOp {
            agent_id,
            query,
            limit,
        }) => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let history = agent.history();
            let mut hits = Vec::new();
            for at in 0..history.row_count() {
                let Some(record) = history.record_at(at) else {
                    continue;
                };
                let entry = ride_std_conversation::prompt::entry(&record);
                let text = serde_json::to_string(&entry).unwrap_or_default();
                let needle = query.to_lowercase();
                if text.to_lowercase().contains(&needle) {
                    hits.push(entry);
                    if hits.len() >= limit as usize {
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
        AgentOpsRequest::PostToAgent(PostToAgentOp {
            agent_id,
            content,
            extra_json,
            notification,
        }) => {
            let extra: ride_std_conversation::types_ext::Extra =
                serde_json::from_str(&extra_json.unwrap_or_else(|| "{}".into())).map_err(fail)?;
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let (content, extra) = if notification {
                (content, extra)
            } else {
                // A non-notification is an untrusted turn from an external
                // source: it must walk the same ingest chain as any other.
                crate::onion::ingest_prompt(
                    &agent_id,
                    uuid::Uuid::new_v4().to_string(),
                    content,
                    extra,
                )
                .await
                .map_err(fail)?
                .ok_or_else(|| BusError::new("invalid_request", "turn refused by ingest policy"))?
            };
            let item = InboxItem::Prompt(content);
            let id = if notification {
                agent.notify(item, extra).await.map_err(fail)?
            } else {
                agent.send(item, extra).await.map_err(fail)?
            };
            Ok(Some(json!({ "item_id": id })))
        }
        AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
            agent_id,
            item_id,
            sink_channel,
        }) => {
            let agent = workspace.agent(&agent_id).await.map_err(fail)?;
            let updates = agent.watch().await.map_err(fail)?;
            crate::platform::rt::spawn(async move {
                // Keep the runtime alive for the whole wait: dropping it here
                // would unload the very agent whose ending we are watching.
                let ended = wait_for_item(updates, &item_id).await;
                let answer = if matches!(ended, Ok(Ending::Idle)) {
                    last_answer(agent.history())
                } else {
                    None
                };
                let error = match &ended {
                    Ok(Ending::Failed(message)) | Err(message) => Some(message.clone()),
                    _ => None,
                };
                let status = match &ended {
                    Ok(Ending::Idle) => "idle",
                    Ok(Ending::Interrupted) => "interrupted",
                    Ok(Ending::Failed(_)) | Err(_) => "failed",
                };
                drop(agent);
                let _ = emit_event(
                    &sink_channel,
                    &json!({
                        "agent_id": agent_id,
                        "item_id": item_id,
                        "status": status,
                        "answer": answer,
                        "error": error,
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

/// The answer a settled turn ended on, read backwards from the end of the
/// conversation and stopping at the turn's own prompt or a compaction — so an
/// earlier turn's answer is never relayed again. Moved from `sources/stdio.rs`.
fn last_answer(history: &crate::workspace::conversation::History) -> Option<String> {
    let mut at = history.row_count();
    while at > 0 {
        at -= 1;
        let record = history.record_at(at)?;
        match &record.prompt {
            Prompt::Provider(prompt) if prompt.role == Role::Assistant => {
                if record.state != State::Done {
                    return None;
                }
                let text = prompt
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return (!text.trim().is_empty()).then_some(text);
            }
            Prompt::Provider(prompt) if prompt.role == Role::User => return None,
            Prompt::Compaction(_) => return None,
            _ => {}
        }
    }
    None
}
