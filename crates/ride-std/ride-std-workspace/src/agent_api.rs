//! The typed `ride-std::agent::api` client over `ride:std-agent/api` (used by
//! portable bundle export/import and provider pushes).

use crate::bundle::AgentRecord;
use crate::error::RideError;
pub(crate) use crate::ride::std_agent::api::{
    AgentMeta, AgentView, ApiReply, ApiRequest, ApiResponse, CreateRequest, GetRequest,
    MediaWriteRequest, ProvidersResponse,
};
use chrono::{DateTime, Utc};

pub(crate) const AGENT_API: &str = "ride-std::agent::api";

pub(crate) fn agent_record(meta: AgentMeta) -> AgentRecord {
    let created_at = DateTime::parse_from_rfc3339(&meta.created_at)
        .unwrap_or_else(|_| Utc::now().fixed_offset());
    AgentRecord {
        id: meta.id,
        name: meta.name,
        model: meta.model,
        effort: meta.effort,
        created_at,
        parent_id: meta.parent_id,
        description: meta.description,
        avatar: meta.avatar,
        cached_spent: meta.cached_spent,
        last_active_at: meta.last_active_at,
    }
}

pub(crate) async fn call(request: &ApiRequest) -> Result<ApiReply, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = crate::network::call(AGENT_API, &frame)
        .await
        .map_err(RideError::Bus)?
        .ok_or_else(|| RideError::Bus("nothing answered on the agent channel".to_string()))?;
    match serde_json::from_slice::<ApiResponse>(&answer)? {
        ApiResponse::Ok(reply) => Ok(reply),
        ApiResponse::Err(failure) => Err(RideError::agent(
            failure.code,
            failure.message,
            failure.status.unwrap_or(500),
        )),
    }
}

pub(crate) async fn set_providers(providers_json: String) -> Result<(), RideError> {
    call(&ApiRequest::SetProviders(providers_json))
        .await
        .map(|_| ())
}

pub(crate) async fn list() -> Result<Vec<AgentView>, RideError> {
    match call(&ApiRequest::ListAgents).await? {
        ApiReply::Views(views) => Ok(views),
        _ => Err(RideError::Bus(
            "the agent answered list with something else".into(),
        )),
    }
}

pub(crate) async fn view(id: &str, open: bool) -> Result<AgentView, RideError> {
    match call(&ApiRequest::Get(GetRequest {
        id: id.to_string(),
        open,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(view),
        _ => Err(RideError::Bus(
            "the agent answered get with something else".into(),
        )),
    }
}

pub(crate) async fn record(id: &str) -> Result<AgentRecord, RideError> {
    Ok(agent_record(view(id, false).await?.meta))
}

pub(crate) async fn create(
    name: &str,
    model: Option<&str>,
    effort: Option<&str>,
    parent_id: Option<&str>,
    media_owner: Option<&str>,
    subagent: bool,
) -> Result<AgentView, RideError> {
    match call(&ApiRequest::Create(CreateRequest {
        name: name.to_string(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        parent_id: parent_id.map(str::to_string),
        media_owner: media_owner.map(str::to_string),
        subagent,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(view),
        _ => Err(RideError::Bus(
            "the agent answered create with something else".into(),
        )),
    }
}

pub(crate) async fn delete(id: &str) -> Result<Vec<String>, RideError> {
    match call(&ApiRequest::Delete(id.to_string())).await? {
        ApiReply::Deleted(family) => Ok(family),
        _ => Err(RideError::Bus(
            "the agent answered delete with something else".into(),
        )),
    }
}

pub(crate) async fn media_dir(owner: &str) -> Result<String, RideError> {
    match call(&ApiRequest::MediaDir(owner.to_string())).await? {
        ApiReply::Path(path) => Ok(path),
        _ => Err(RideError::Bus(
            "the agent answered media_dir with something else".into(),
        )),
    }
}

pub(crate) async fn media_write(
    owner: &str,
    relative: &str,
    bytes_base64: String,
) -> Result<(), RideError> {
    call(&ApiRequest::MediaWrite(MediaWriteRequest {
        owner: owner.to_string(),
        relative: relative.to_string(),
        bytes_base64,
    }))
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wit_api_response_decodes_failure_with_code_and_status() {
        let err = ApiResponse::Err(crate::ride::std_persist::types::Failure {
            code: "unknown_agent".into(),
            message: "agent `ghost` is unknown".into(),
            status: Some(404),
            detail: None,
        });
        let raw = serde_json::to_vec(&err).expect("failure serializes");
        let parsed: ApiResponse = serde_json::from_slice(&raw).expect("failure parses");
        let ApiResponse::Err(failure) = parsed else {
            panic!("expected failure response");
        };
        assert_eq!(failure.code, "unknown_agent");
        assert_eq!(failure.status, Some(404));
    }
}
