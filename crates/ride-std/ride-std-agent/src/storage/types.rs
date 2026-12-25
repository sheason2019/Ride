//! Central storage domain types: conversation records and status helpers.

pub use crate::contract::{
    AgentEvent, ContextMessage, Failure, InboxEntry, NoticeAppendedEvent, OwedToolResultsEvent,
    RecordCutEvent, RecordEntry as Record, RecoveryPromptEvent, Spent, State, Status,
    StatusChangedEvent,
};
use crate::contract::{ContentBlock, Usage};
use serde_json::Value;

impl Record {
    pub fn usage(&self) -> Option<Usage> {
        let empty = self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none();
        (!empty).then_some(Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
        })
    }

    pub fn content(&self) -> &[ContentBlock] {
        &self.prompt.content
    }

    pub fn extra_value(&self) -> Value {
        self.prompt
            .extra_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null)
    }

    pub fn kind(&self) -> Option<String> {
        self.extra_value()
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    pub fn is_compaction(&self) -> bool {
        self.kind().as_deref() == Some("compaction")
    }

    pub fn is_notice(&self) -> bool {
        self.kind().as_deref() == Some("notice")
    }

    pub fn kept_from(&self) -> Option<String> {
        self.extra_value()
            .get("kept_from")
            .and_then(Value::as_str)
            .map(str::to_string)
    }
}

pub fn status_is_busy(status: &Status) -> bool {
    matches!(status, Status::Answering | Status::Compacting)
}

pub fn is_streaming_event(event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::DraftDelta(_) | AgentEvent::ToolOutput(_))
}

pub fn is_coarse_event(event: &AgentEvent) -> bool {
    !is_streaming_event(event)
}

pub fn event_agent_id(event: &AgentEvent) -> &str {
    match event {
        AgentEvent::UserPrompt(ev) => &ev.agent_id,
        AgentEvent::AssistantStarted(ev) => &ev.agent_id,
        AgentEvent::DraftDelta(ev) => &ev.agent_id,
        AgentEvent::ThinkingMarked(ev) => &ev.agent_id,
        AgentEvent::AssistantFinished(ev) => &ev.agent_id,
        AgentEvent::ToolStarted(ev) => &ev.agent_id,
        AgentEvent::ToolOutput(ev) => &ev.agent_id,
        AgentEvent::ToolFinished(ev) => &ev.agent_id,
        AgentEvent::Compacted(ev) => &ev.agent_id,
        AgentEvent::NoticeAppended(ev) => &ev.agent_id,
        AgentEvent::RecordCut(ev) => &ev.agent_id,
        AgentEvent::OwedToolResults(ev) => &ev.agent_id,
        AgentEvent::RecoveryPrompted(ev) => &ev.agent_id,
        AgentEvent::StatusChanged(ev) => &ev.agent_id,
        AgentEvent::InboxQueued(ev) => &ev.agent_id,
        AgentEvent::InboxRemoved(ev) => &ev.agent_id,
        AgentEvent::AgentCreated(id)
        | AgentEvent::AgentDeleted(id)
        | AgentEvent::TurnDetached(id) => id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::PromptDelta;
    use crate::contract::{DraftDeltaEvent, ThinkingMarkedEvent, ToolOutputEvent};

    #[test]
    fn thinking_marked_is_coarse_while_deltas_stay_streaming() {
        let mark = AgentEvent::ThinkingMarked(ThinkingMarkedEvent {
            agent_id: "a1".into(),
            ended: false,
        });
        assert!(is_coarse_event(&mark));
        assert!(!is_streaming_event(&mark));

        let draft = AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: "a1".into(),
            delta: PromptDelta::Text("hi".into()),
        });
        assert!(is_streaming_event(&draft));
        assert!(!is_coarse_event(&draft));

        let output = AgentEvent::ToolOutput(ToolOutputEvent {
            agent_id: "a1".into(),
            call_id: "c1".into(),
            chunk: "ok".into(),
        });
        assert!(is_streaming_event(&output));
        assert!(!is_coarse_event(&output));
    }
}
