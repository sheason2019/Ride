//! The channels this module asks `ride-std-persist` on directly: recovery
//! bootstrap, interruption, summary/answer queries, and snapshot export/import.

use crate::error::RideError;
use crate::network;
use crate::ride::std_agent::events::Failure;
use crate::ride::std_persist::types::{
    BootstrapReply, BootstrapRequest, ImportSnapshotRequest, InterruptRequest, ServerReply,
    ServerRequest, ServerResponse,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

const SERVER: &str = "ride-std::persist::server";

async fn call_raw<Req: Serialize, Resp: DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Resp, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = network::call(channel, &frame)
        .await
        .map_err(RideError::Bus)?
        .ok_or_else(|| RideError::Bus(format!("nothing answered on `{channel}`")))?;
    serde_json::from_slice(&answer).map_err(Into::into)
}

async fn optional_server(request: &ServerRequest) -> Result<Option<ServerReply>, RideError> {
    let Some(raw) = network::optional_call(SERVER, request)
        .await
        .map_err(RideError::Bus)?
    else {
        return Ok(None);
    };
    match serde_json::from_slice::<ServerResponse>(&raw)? {
        ServerResponse::Ok(reply) => Ok(Some(reply)),
        ServerResponse::Err(failure) => Err(refused(failure)),
    }
}

async fn call_server(request: &ServerRequest) -> Result<ServerReply, RideError> {
    match call_raw::<_, ServerResponse>(SERVER, request).await? {
        ServerResponse::Ok(reply) => Ok(reply),
        ServerResponse::Err(failure) => Err(refused(failure)),
    }
}

fn refused(failure: Failure) -> RideError {
    let status = failure.status.unwrap_or(match failure.code.as_str() {
        "unknown_agent" | "unknown_record" => 404,
        "invalid_request" => 400,
        _ => 500,
    });
    RideError::agent(failure.code, failure.message, status)
}

pub(crate) async fn pending_recovery() -> Vec<String> {
    match optional_server(&ServerRequest::PendingRecovery).await {
        Ok(Some(ServerReply::AgentIds(ids))) => ids,
        _ => Vec::new(),
    }
}

pub(crate) async fn bootstrap(
    agent_id: &str,
    now_secs: i64,
    at: &str,
    read_only: bool,
) -> Result<Option<BootstrapReply>, RideError> {
    match optional_server(&ServerRequest::Bootstrap(BootstrapRequest {
        agent_id: agent_id.to_string(),
        now_secs,
        at: at.to_string(),
        read_only,
    }))
    .await?
    {
        Some(ServerReply::Bootstrap(reply)) => Ok(Some(reply)),
        _ => Ok(None),
    }
}

pub(crate) async fn interrupt(agent_id: &str, at: &str) -> Result<(), RideError> {
    optional_server(&ServerRequest::Interrupt(InterruptRequest {
        agent_id: agent_id.to_string(),
        at: at.to_string(),
    }))
    .await
    .map(|_| ())
}

pub(crate) async fn snapshot_file(agent_id: &str) -> Result<String, RideError> {
    match call_server(&ServerRequest::SnapshotFile(agent_id.to_string())).await? {
        ServerReply::Path(path) => Ok(path),
        _ => Err(RideError::Bus(
            "the persistence module named no snapshot file".into(),
        )),
    }
}

pub(crate) async fn import_snapshot(agent_id: &str, path: &str) -> Result<(), RideError> {
    call_server(&ServerRequest::ImportSnapshot(ImportSnapshotRequest {
        agent_id: agent_id.to_string(),
        path: path.to_string(),
    }))
    .await
    .map(|_| ())
}
