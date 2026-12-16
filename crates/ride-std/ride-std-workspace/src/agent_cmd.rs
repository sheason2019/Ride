//! Dispatches turn commands onto `ride-std::agent::cmd` and emits
//! authoritative entity/inbox events onto `ride-std::agent::event`.

use crate::config::ResolvedModel;
use crate::error::RideError;
use crate::network;
use crate::ride::std_agent::agent::{
    AgentCommand, AgentCommandReply, CompactCmd, EnqueueCmd, ResumeCmd, RunConfig,
};
use crate::ride::std_agent::events::{
    AgentEvent, InboxQueuedEvent, InboxRemovedEvent, Status, StatusChangedEvent,
};
use crate::store::AgentRecord;

pub(crate) const AGENT_CMD: &str = "ride-std::agent::cmd";
pub(crate) const AGENT_EVENT: &str = "ride-std::agent::event";

pub(crate) fn run_config(record: &AgentRecord, resolved: &ResolvedModel) -> RunConfig {
    RunConfig {
        provider: resolved.endpoint.clone(),
        model: resolved.model_config(record.effort.as_deref()),
        subagent: record.subagent,
        vision: resolved.sees_images,
        context_window: resolved.context_length,
        compact_effort: resolved.compact_effort(),
    }
}

pub(crate) async fn emit_event(event: &AgentEvent) -> Result<(), RideError> {
    let bytes = serde_json::to_vec(event)?;
    let key = crate::agent_live::event_agent_id(event).map(str::to_string);
    network::publish(AGENT_EVENT, bytes, key)
        .await
        .map_err(RideError::Bus)
}

pub(crate) async fn emit_status(agent_id: &str, status: &Status) -> Result<(), RideError> {
    emit_event(&AgentEvent::StatusChanged(StatusChangedEvent {
        agent_id: agent_id.to_string(),
        status: status.clone(),
        inbox_id: None,
    }))
    .await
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
