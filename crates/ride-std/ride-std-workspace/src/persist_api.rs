//! The channels this module asks `ride-std-persist` on directly: one agent's
//! conversation and the snapshot file a bundle packs and lands, spoken over
//! the WIT-defined `ride:std-persist/types` contract.

use crate::doc::error::RideError;
use crate::network;
use crate::ride::std_persist::types::{
    Failure, HomeRequest, HomeResponse, ImportSnapshotRequest, PageRead, RecordByIdRead,
    RecordEntry, SearchRead, ServerRead, ServerReply, ServerRequest, ServerResponse,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

const SERVER: &str = "ride-std::persist::server";
const AGENT_HOME: &str = "ride-std::persist::agent-home";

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

pub(crate) async fn history_page(
    agent_id: &str,
    before: Option<Uuid>,
    limit: u32,
) -> Result<Vec<RecordEntry>, RideError> {
    let reply = call_server(&ServerRequest::Read(ServerRead::Page(PageRead {
        agent_id: agent_id.to_string(),
        before: before.map(|id| id.to_string()),
        limit,
    })))
    .await?;
    Ok(reply.records.unwrap_or_default())
}

pub(crate) async fn history_record(
    agent_id: &str,
    record_id: Uuid,
) -> Result<RecordEntry, RideError> {
    let reply = call_server(&ServerRequest::Read(ServerRead::RecordById(
        RecordByIdRead {
            agent_id: agent_id.to_string(),
            id: record_id.to_string(),
        },
    )))
    .await?;
    reply.entry.ok_or_else(|| {
        RideError::agent(
            "unknown_record",
            format!("record `{record_id}` was not found"),
            404,
        )
    })
}

pub(crate) async fn search_history(
    agent_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<RecordEntry>, RideError> {
    let reply = call_server(&ServerRequest::Read(ServerRead::Search(SearchRead {
        agent_id: agent_id.to_string(),
        query: query.to_string(),
        limit,
    })))
    .await?;
    Ok(reply.records.unwrap_or_default())
}

pub(crate) async fn snapshot_file(agent_id: &str) -> Result<String, RideError> {
    let reply = call_server(&ServerRequest::SnapshotFile(agent_id.to_string())).await?;
    reply
        .path
        .ok_or_else(|| RideError::Bus("the persistence module named no snapshot file".into()))
}

pub(crate) async fn agent_home(agent_id: &str) -> Result<String, RideError> {
    match call_raw::<_, HomeResponse>(
        AGENT_HOME,
        &HomeRequest {
            agent_id: agent_id.to_string(),
        },
    )
    .await?
    {
        HomeResponse::Ok(reply) => reply.home.ok_or_else(|| {
            RideError::Bus(format!("the agent module named no home for `{agent_id}`"))
        }),
        HomeResponse::Err(failure) => Err(refused(failure)),
    }
}

pub(crate) async fn import_snapshot(home: &str, path: &str) -> Result<(), RideError> {
    call_server(&ServerRequest::ImportSnapshot(ImportSnapshotRequest {
        home: home.to_string(),
        path: path.to_string(),
    }))
    .await
    .map(|_| ())
}
