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
        AgentOpsRequest::AgentProfileSet { agent_id, profile } => {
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
        _ => unreachable!("profile only handles profile operations"),
    }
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
