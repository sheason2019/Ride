//! The typed `ride-std::agent::api` client over `ride:std-agent/api`.

use crate::doc::Status;
use crate::doc::error::RideError;
use crate::doc::status::AgentRecord;
pub(crate) use crate::ride::std_agent::api::{
    AgentChangedEvent, AgentMeta, AgentView, ApiReply, ApiRequest, ApiResponse, CreateRequest,
    FieldPatch, GetRequest, MediaWriteRequest, PostRequest, ProvidersResponse, PutRequest,
};
use crate::ride::std_persist::types::{InboxEntry, Status as WireStatus};
use crate::ride::std_provider::types::ContentBlock;
use chrono::{DateTime, Utc};

/// The channel this module asks the agent module on.
pub(crate) const AGENT_API: &str = "ride-std::agent::api";

pub(crate) fn status_from_wire(status: WireStatus) -> Status {
    match status {
        WireStatus::Idle => Status::Idle,
        WireStatus::Answering => Status::Answering,
        WireStatus::Compacting => Status::Compacting,
        WireStatus::Interrupted => Status::Interrupted,
        WireStatus::Failed(msg) => Status::Failed(msg),
    }
}

pub(crate) fn parse_field_patch(opt: Option<Option<String>>) -> Option<FieldPatch> {
    opt.map(|inner| match inner {
        Some(v) => FieldPatch::Set(v),
        None => FieldPatch::Clear,
    })
}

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

pub(crate) async fn put(req: PutRequest) -> Result<AgentView, RideError> {
    match call(&ApiRequest::Put(req)).await? {
        ApiReply::View(view) => Ok(view),
        _ => Err(RideError::Bus(
            "the agent answered put with something else".into(),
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

pub(crate) async fn withdraw(id: &str) -> Result<Option<InboxEntry>, RideError> {
    match call(&ApiRequest::Withdraw(id.to_string())).await? {
        ApiReply::Withdrawn(entry) => Ok(entry),
        _ => Err(RideError::Bus(
            "the agent answered withdraw with something else".into(),
        )),
    }
}

pub(crate) async fn interrupt(id: &str) -> Result<(), RideError> {
    call(&ApiRequest::Interrupt(id.to_string()))
        .await
        .map(|_| ())
}

pub(crate) async fn compact(id: &str) -> Result<(), RideError> {
    call(&ApiRequest::Compact(id.to_string())).await.map(|_| ())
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

pub(crate) async fn post(
    id: &str,
    content: Vec<ContentBlock>,
    extra: crate::doc::Extra,
    notification: bool,
    watch_sink: Option<&str>,
) -> Result<uuid::Uuid, RideError> {
    let extra_json = if extra.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&extra)?)
    };
    match call(&ApiRequest::Post(PostRequest {
        id: id.to_string(),
        content,
        extra_json,
        notification,
        watch_sink: watch_sink.map(str::to_string),
    }))
    .await?
    {
        ApiReply::ItemId(id) => id
            .parse()
            .map_err(|err| RideError::Bus(format!("invalid item_id `{id}`: {err}"))),
        _ => Err(RideError::Bus(
            "the agent answered post with something else".into(),
        )),
    }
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
