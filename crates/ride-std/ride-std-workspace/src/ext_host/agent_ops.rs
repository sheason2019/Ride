//! The controlled agent operations a zero-permission bundle may ask the core to
//! perform. Every one is a request on `ride-std::agent::api`: the bundle never
//! opens a row, a media file or a document itself.

use crate::agent_api::{self, Request};
use crate::ride::std_workspace::ext::{
    AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, PostToAgentOp, ReadHistoryPageOp,
    WatchSubAgentOp,
};
use serde_json::{Value, json};

fn fail(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// The remaining operation set, each answered from the one module that owns the
/// agent rows and their conversations. The tools the workspace owns call its
/// functions directly; only what another bundle still asks for crosses this bus.
pub async fn agent_ops(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: AgentOpsRequest =
        serde_json::from_slice(&request).map_err(|err| err.to_string())?;
    let ride = crate::server::workspace().map_err(|err| err.message)?;
    let value = match request {
        AgentOpsRequest::AgentProfileGet(agent_id) => Some(profile_get(&ride, &agent_id).await?),
        AgentOpsRequest::AgentProfileSet(op) => {
            profile_set(&ride, op).await?;
            None
        }
        AgentOpsRequest::ReadHistoryPage(ReadHistoryPageOp {
            agent_id,
            before,
            limit,
        }) => {
            // The same cursor the `audit` tool uses: a record id, not an index.
            // A malformed id refuses instead of silently starting over.
            let before = before
                .map(|id| {
                    id.parse()
                        .map_err(|_| "before must be a record id".to_string())
                })
                .transpose()?;
            let page: Vec<Value> = agent_api::call_typed(&Request::HistoryPage {
                id: agent_id,
                before,
                limit,
            })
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
            let extra: crate::doc::Extra =
                serde_json::from_str(&extra_json.unwrap_or_else(|| "{}".into())).map_err(fail)?;
            let id = agent_api::post(&ride, &agent_id, content, extra, notification)
                .await
                .map_err(fail)?;
            Some(json!({ "item_id": id }))
        }
        AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
            agent_id,
            item_id,
            sink_channel,
        }) => {
            let _ = sink_channel;
            agent_api::watch_finish(&ride, &agent_id, &item_id)
                .await
                .map_err(fail)?;
            None
        }
    };
    let response = AgentOpsResponse {
        value_json: value.map(|v| serde_json::to_string(&v).unwrap_or_default()),
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

async fn profile_get(
    ride: &std::sync::Arc<crate::workspace::Ride>,
    agent_id: &str,
) -> Result<Value, String> {
    let record = agent_api::record(ride, agent_id).await.map_err(fail)?;
    let top = agent_api::top_agent_id(ride, agent_id)
        .await
        .map_err(fail)?;
    let parent_id = ride.relations.parent_of(agent_id).await;
    Ok(json!({
        "agent_id": record.id,
        "name": record.name,
        "description": record.description,
        "avatar": record.avatar,
        "parent_id": parent_id,
        "top_agent_id": top,
    }))
}

async fn profile_set(
    ride: &std::sync::Arc<crate::workspace::Ride>,
    op: AgentProfileSetOp,
) -> Result<(), String> {
    let mut profile: Value = serde_json::from_str(&op.profile_json).map_err(fail)?;
    // The guest picked an image out of the history but cannot touch a file: the
    // core stores its bytes (or validates an asset handle) under the agent's own
    // media directory, through the module that owns it.
    if let Some(handle) = op.avatar_image {
        let stored = store_avatar(ride, &op.agent_id, &handle).await?;
        if let Some(map) = profile.as_object_mut() {
            map.insert("avatar".into(), Value::String(stored));
        }
    }
    // One atomic write on the row the agent module owns: the fields this call
    // names, and nothing else.
    let name = profile
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string);
    let description = profile
        .get("description")
        .map(|value| value.as_str().map(str::to_string));
    let avatar = profile
        .get("avatar")
        .map(|value| value.as_str().map(str::to_string));
    agent_api::put(
        ride,
        &op.agent_id,
        agent_api::Put {
            name,
            description,
            avatar,
            ..Default::default()
        },
    )
    .await
    .map_err(fail)?;
    Ok(())
}

/// The `asset:` handle an avatar image becomes. A data URL's bytes are written
/// under the owner's media by the module that owns it, and a handle already
/// externalised is kept as it stands — the module checks it names a file.
async fn store_avatar(
    ride: &std::sync::Arc<crate::workspace::Ride>,
    agent_id: &str,
    handle: &str,
) -> Result<String, String> {
    if handle.starts_with("asset:") {
        return Ok(handle.to_string());
    }
    if !handle.starts_with("data:") {
        return Err("avatar must be a data URL or an `asset:<path>` handle".to_string());
    }
    agent_api::put(
        ride,
        agent_id,
        agent_api::Put {
            avatar_data_url: Some(handle.to_string()),
            ..Default::default()
        },
    )
    .await
    .map_err(fail)?;
    // The handle the module wrote is on the row it just answered with.
    let record = agent_api::record(ride, agent_id).await.map_err(fail)?;
    record
        .avatar
        .ok_or_else(|| "the avatar was not kept".to_string())
}
