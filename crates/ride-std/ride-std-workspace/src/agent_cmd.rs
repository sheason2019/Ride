//! Dispatches turn commands onto `ride-std::agent::cmd` and emits
//! authoritative entity/inbox events onto `ride-std::agent::event`.

use crate::config::ResolvedModel;
use crate::error::RideError;
use crate::network;
use crate::ride::std_agent::agent::{
    AgentCommand, AgentCommandReply, CompactCmd, EnqueueCmd, ResumeCmd, RunConfig,
};
use crate::ride::std_agent::events::{
    AgentEvent, ConfigChangedEvent, InboxQueuedEvent, InboxRemovedEvent, Status, StatusChangedEvent,
};
use crate::store::AgentRecord;
use serde_json::json;

pub(crate) const AGENT_CMD: &str = "ride-std::agent::cmd";
pub(crate) const AGENT_EVENT: &str = "ride-std::agent::event";

pub(crate) fn run_config(record: &AgentRecord, resolved: &ResolvedModel) -> RunConfig {
    RunConfig {
        provider: resolved.endpoint.clone(),
        model: resolved.model_config(record.effort.as_deref()),
        subagent: record.subagent,
        places_images: !resolved.sees_images,
        context_window: resolved.context_length,
        compact_effort: resolved.compact_effort(),
    }
}

pub(crate) async fn emit_event(event: &AgentEvent) -> Result<(), RideError> {
    let bytes = serde_json::to_vec(event)?;
    network::callback(AGENT_EVENT, &bytes)
        .await
        .map_err(RideError::Bus)
}

pub(crate) async fn emit_status(agent_id: &str, status: &Status) -> Result<(), RideError> {
    emit_event(&AgentEvent::StatusChanged(StatusChangedEvent {
        agent_id: agent_id.to_string(),
        status: status.clone(),
    }))
    .await
}

pub(crate) async fn emit_config(agent_id: &str, row: &AgentRecord) {
    let _ = emit_event(&AgentEvent::ConfigChanged(ConfigChangedEvent {
        agent_id: agent_id.to_string(),
        model: row.model.clone(),
        effort: row.effort.clone(),
    }))
    .await;
}

pub(crate) async fn emit_inbox_queued(
    agent_id: &str,
    entry: crate::ride::std_agent::events::InboxEntry,
) -> Result<(), RideError> {
    emit_event(&AgentEvent::InboxQueued(InboxQueuedEvent {
        agent_id: agent_id.to_string(),
        entry,
    }))
    .await
}

pub(crate) async fn emit_inbox_removed(agent_id: &str, id: &str) {
    let _ = emit_event(&AgentEvent::InboxRemoved(InboxRemovedEvent {
        agent_id: agent_id.to_string(),
        id: id.to_string(),
    }))
    .await;
}

async fn send_cmd(cmd: &AgentCommand) -> Result<Option<AgentCommandReply>, RideError> {
    let Some(raw) = network::optional_call(AGENT_CMD, cmd)
        .await
        .map_err(RideError::Bus)?
    else {
        return Ok(None);
    };
    serde_json::from_slice(&raw).map(Some).map_err(Into::into)
}

pub(crate) async fn enqueue(cmd: EnqueueCmd) -> Result<(), RideError> {
    send_cmd(&AgentCommand::Enqueue(cmd)).await.map(|_| ())
}

pub(crate) async fn compact(cmd: CompactCmd) -> Result<(), RideError> {
    send_cmd(&AgentCommand::Compact(cmd)).await.map(|_| ())
}

pub(crate) async fn resume(cmd: ResumeCmd) -> Result<(), RideError> {
    send_cmd(&AgentCommand::Resume(cmd)).await.map(|_| ())
}

pub(crate) async fn interrupt(agent_id: &str) {
    let _ = send_cmd(&AgentCommand::Interrupt(agent_id.to_string())).await;
}

pub(crate) async fn close(agent_id: &str) {
    let _ = send_cmd(&AgentCommand::Close(agent_id.to_string())).await;
}

pub(crate) async fn withdraw(agent_id: &str) -> Option<String> {
    send_cmd(&AgentCommand::Withdraw(agent_id.to_string()))
        .await
        .ok()
        .flatten()
        .and_then(|reply| reply.withdrawn_id)
}

pub(crate) async fn notify_task_finish(
    sink: &str,
    agent_id: &str,
    item_id: &str,
    status: &Status,
    answer: Option<String>,
) {
    let (status_str, error) = match status {
        Status::Idle => ("idle", None),
        Status::Interrupted => ("interrupted", None),
        Status::Failed(msg) => ("failed", Some(msg.clone())),
        Status::Answering | Status::Compacting => return,
    };
    let frame = json!({
        "agent_id": agent_id,
        "item_id": item_id,
        "status": status_str,
        "answer": answer,
        "error": error,
    });
    if let Ok(bytes) = serde_json::to_vec(&frame) {
        let _ = network::callback(sink, &bytes).await;
    }
}
