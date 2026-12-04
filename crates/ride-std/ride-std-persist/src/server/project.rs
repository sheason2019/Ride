//! Projects the agent module's domain events onto the daemon-side Loro
//! document: `ride-std-agent` emits what happened (`ride-std::agent::event`),
//! and this projector owns the document shape, parent chain, and draft state.

use super::registry::opened;
use crate::channels::AgentEvent;

pub(crate) fn apply(event: AgentEvent) -> Result<(), String> {
    let held = opened(event.agent_id()).map_err(|err| err.message)?;
    let conversation = &held.conversation;
    match event {
        AgentEvent::EntryAppended { mut record, .. } => {
            record.parent_id = conversation.last_id();
            conversation.append(&record)
        }
        AgentEvent::EntryRewritten { record, .. } => conversation.rewrite(&record),
        AgentEvent::DraftDelta { delta, .. } => conversation.draft_apply(&delta).map(|_| ()),
        AgentEvent::ToolOutput { call_id, chunk, .. } => {
            conversation.draft_output(&call_id, &chunk).map(|_| ())
        }
        AgentEvent::ThinkingMarked {
            started_at,
            ended_at,
            ..
        } => conversation
            .draft_thinking(started_at, ended_at)
            .map(|_| ()),
        AgentEvent::DraftEnded { .. } => conversation.draft_end().map(|_| ()),
        AgentEvent::StatusChanged { status, .. } => conversation.set_state(&status),
        AgentEvent::ConfigChanged { model, effort, .. } => {
            conversation.set_config(model.as_deref(), effort.as_deref())
        }
        AgentEvent::InboxQueued { entry, .. } => conversation.inbox_append(&entry).map(|_| ()),
        AgentEvent::InboxRemoved { id, .. } => conversation.inbox_remove(&id).map(|_| ()),
        AgentEvent::RecoveryReset { .. } => conversation.reset_recovery_attempts(),
    }
}
