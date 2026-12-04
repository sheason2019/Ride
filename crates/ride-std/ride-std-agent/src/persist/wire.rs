//! The persistence module's WIT-defined wire contract (`ride:std-persist/types`)
//! and conversions between it and this module's in-process domain types.

pub(crate) use crate::ride::std_persist::types::{
    AgentEvent, Compaction as WireCompaction, ConfigChangedEvent, DraftDeltaEvent, Failure,
    HomeReply, HomeRequest, HomeResponse, InboxEntry as WireInboxEntry, InboxQueuedEvent,
    InboxRemovedEvent, Notice as WireNotice, OpenRequest, Prompt as WirePrompt, RecordAtRead,
    RecordByIdRead, RecordEntry, RecordEvent, RecordRecoveryRequest, ServerRead, ServerReply,
    ServerRequest, ServerResponse, Spent as WireSpent, State as WireState, Status as WireStatus,
    StatusChangedEvent, ThinkingMarkedEvent, ToolOutputEvent,
};

use crate::doc::status::{Spent, Status};
use crate::doc::{Body, InboxEntry, State};
use crate::engine::Entry;
use crate::ride::std_provider::types::Usage;
use crate::store::StoreError;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// The channel the daemon-side documents are asked on.
pub(crate) const SERVER_CHANNEL: &str = "ride-std::persist::server";
/// The channel this module emits domain events on for persistence projection.
pub(crate) const AGENT_EVENT_CHANNEL: &str = "ride-std::agent::event";
/// The reverse lookup this module answers for an agent nobody opened yet:
/// where that agent's files live.
pub(crate) const HOME_CHANNEL: &str = "ride-std::persist::agent-home";

impl Failure {
    /// This refusal as the agent's own vocabulary, keeping the code a caller
    /// switches on: a corrupt document stays `corrupt`, a file that would not
    /// write stays `io`, and anything else keeps the word it came with.
    pub(crate) fn into_store_error(self) -> StoreError {
        match self.code.as_str() {
            "corrupt" => StoreError::Corrupt(self.message),
            "io" => StoreError::Io(std::io::Error::other(self.message)),
            code => StoreError::Persist {
                code: code.to_string(),
                message: self.message,
            },
        }
    }
}

fn state_to_wire(state: State) -> WireState {
    match state {
        State::Done => WireState::Done,
        State::Writing => WireState::Writing,
        State::Cut => WireState::Cut,
    }
}

fn state_from_wire(state: WireState) -> State {
    match state {
        WireState::Done => State::Done,
        WireState::Writing => State::Writing,
        WireState::Cut => State::Cut,
    }
}

pub(crate) fn status_to_wire(status: &Status) -> WireStatus {
    match status {
        Status::Idle => WireStatus::Idle,
        Status::Answering => WireStatus::Answering,
        Status::Compacting => WireStatus::Compacting,
        Status::Interrupted => WireStatus::Interrupted,
        Status::Failed(msg) => WireStatus::Failed(msg.clone()),
    }
}

pub(crate) fn status_from_wire(status: WireStatus) -> Status {
    match status {
        WireStatus::Idle => Status::Idle,
        WireStatus::Answering => Status::Answering,
        WireStatus::Compacting => Status::Compacting,
        WireStatus::Interrupted => Status::Interrupted,
        WireStatus::Failed(msg) => Status::Failed(msg),
    }
}

pub(crate) fn spent_from_wire(spent: WireSpent) -> Spent {
    Spent {
        input_tokens: spent.input_tokens,
        output_tokens: spent.output_tokens,
        cache_read_tokens: spent.cache_read_tokens,
        cache_write_tokens: spent.cache_write_tokens,
    }
}

pub(crate) fn record_of(entry: &Entry) -> RecordEntry {
    let usage = entry.usage.unwrap_or(Usage::ZERO);
    let prompt = match &entry.body {
        Body::Provider(p) => WirePrompt::Provider(p.clone()),
        Body::Compaction(c) => WirePrompt::Compaction(WireCompaction {
            content: c.content.clone(),
            kept_from: c.kept_from.map(|id| id.to_string()),
        }),
        Body::Notice(crate::doc::engine::Notice::Interrupted) => {
            WirePrompt::Notice(WireNotice::Interrupted)
        }
        Body::Notice(crate::doc::engine::Notice::Failed { message }) => {
            WirePrompt::Notice(WireNotice::Failed(message.clone()))
        }
    };
    RecordEntry {
        id: entry.id.to_string(),
        parent_id: None,
        created_at: entry.at.to_rfc3339(),
        prompt,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        state: state_to_wire(entry.state),
        thinking_started_at: entry.thinking_started_at.map(|at| at.to_rfc3339()),
        thinking_ended_at: entry.thinking_ended_at.map(|at| at.to_rfc3339()),
    }
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, StoreError> {
    Uuid::parse_str(raw)
        .map_err(|err| StoreError::Corrupt(format!("invalid `{field}` uuid `{raw}`: {err}")))
}

fn parse_time(raw: &str, field: &str) -> Result<DateTime<Utc>, StoreError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| StoreError::Corrupt(format!("invalid `{field}` timestamp `{raw}`: {err}")))
}

pub(crate) fn entry_from_record(record: RecordEntry) -> Result<Entry, StoreError> {
    let usage = Usage {
        input_tokens: record.input_tokens,
        output_tokens: record.output_tokens,
        cache_read_tokens: record.cache_read_tokens,
        cache_write_tokens: record.cache_write_tokens,
    };
    let body = match record.prompt {
        WirePrompt::Provider(p) => Body::Provider(p),
        WirePrompt::Compaction(c) => Body::Compaction(crate::doc::engine::Compaction {
            content: c.content,
            kept_from: c.kept_from.and_then(|s| Uuid::parse_str(&s).ok()),
        }),
        WirePrompt::Notice(WireNotice::Interrupted) => {
            Body::Notice(crate::doc::engine::Notice::Interrupted)
        }
        WirePrompt::Notice(WireNotice::Failed(message)) => {
            Body::Notice(crate::doc::engine::Notice::Failed { message })
        }
    };
    Ok(Entry {
        id: parse_uuid(&record.id, "id")?,
        at: parse_time(&record.created_at, "created_at")?,
        body,
        usage: usage.counted().then_some(usage),
        state: state_from_wire(record.state),
        thinking_started_at: record
            .thinking_started_at
            .and_then(|s| parse_time(&s, "thinking_started_at").ok()),
        thinking_ended_at: record
            .thinking_ended_at
            .and_then(|s| parse_time(&s, "thinking_ended_at").ok()),
    })
}

pub(crate) fn inbox_entry_to_wire(entry: &InboxEntry) -> WireInboxEntry {
    WireInboxEntry {
        id: entry.id.to_string(),
        role: entry.role,
        content: entry.content.clone(),
        sent_at: entry.sent_at.to_rfc3339(),
        extra_json: (!entry.extra.is_empty())
            .then(|| serde_json::to_string(&entry.extra).unwrap_or_default()),
        taken: entry.taken.map(|at| at.to_rfc3339()),
        notification: entry.notification,
    }
}

pub(crate) fn inbox_entry_from_wire(entry: WireInboxEntry) -> Result<InboxEntry, StoreError> {
    let extra = entry
        .extra_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    Ok(InboxEntry {
        id: parse_uuid(&entry.id, "inbox.id")?,
        role: entry.role,
        content: entry.content,
        sent_at: parse_time(&entry.sent_at, "inbox.sent_at")?,
        extra,
        taken: entry.taken.and_then(|s| parse_time(&s, "inbox.taken").ok()),
        notification: entry.notification,
    })
}

pub(crate) fn home_reply(home: &std::path::Path) -> Vec<u8> {
    serde_json::to_vec(&HomeResponse::Ok(HomeReply {
        home: Some(home.display().to_string()),
    }))
    .unwrap_or_default()
}

/// The refusal this module answers `agent_id` with when it names no agent.
pub(crate) fn home_refusal(failure: Failure) -> Vec<u8> {
    serde_json::to_vec(&HomeResponse::Err(failure)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Prompt, Role};

    fn sample_entry() -> Entry {
        Entry {
            id: Uuid::from_u128(1),
            at: Utc::now(),
            body: Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text("hi".into())],
            )),
            usage: Some(Usage {
                input_tokens: Some(7),
                output_tokens: Some(3),
                cache_read_tokens: None,
                cache_write_tokens: Some(1),
            }),
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    #[test]
    fn an_entry_survives_the_round_trip() {
        let entry = sample_entry();
        let wrote = record_of(&entry);
        assert_eq!(wrote.parent_id, None);
        assert_eq!(entry_from_record(wrote).expect("valid record"), entry);
    }

    #[test]
    fn a_row_that_reported_nothing_carries_no_usage() {
        let mut entry = sample_entry();
        entry.usage = None;
        let wrote = record_of(&entry);
        assert_eq!(entry_from_record(wrote).expect("valid record").usage, None);
    }

    #[test]
    fn agent_event_round_trips_through_wit_variant() {
        let event = AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: "alice".into(),
            status: WireStatus::Failed("no model".into()),
        });
        let text = serde_json::to_string(&event).expect("event serializes");
        let read: AgentEvent = serde_json::from_str(&text).expect("event reads back");
        assert!(matches!(
            read,
            AgentEvent::StatusChanged(StatusChangedEvent {
                status: WireStatus::Failed(msg),
                ..
            }) if msg == "no model"
        ));
    }
}
