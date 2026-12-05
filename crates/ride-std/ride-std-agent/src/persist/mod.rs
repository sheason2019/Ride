//! One agent's history, as this module sees it: the rows it reads, and the
//! writes it asks for.
//!
//! The document itself — the Loro document, its snapshot, its stream — lives in
//! `ride-std-persist`. What stays here is the vocabulary a turn speaks: read the
//! context, append an entry, settle the one being written, say what the run is
//! doing. Every call is one request on the persistence module's WIT-typed
//! channel; there is no in-memory backend, because every caller in production
//! has a document.

pub(crate) mod wire;

pub(crate) use wire::{
    AGENT_EVENT_CHANNEL, AgentEvent, ConfigChangedEvent, DraftDeltaEvent, Failure, HOME_CHANNEL,
    HomeRequest, InboxQueuedEvent, InboxRemovedEvent, OpenRequest, PageRead, RecordAtRead,
    RecordByIdRead, RecordEntry, RecordEvent, RecordRecoveryRequest, SERVER_CHANNEL, ServerRead,
    ServerReply, ServerRequest, ServerResponse, StatusChangedEvent, ThinkingMarkedEvent,
    ToolOutputEvent, entry_from_record, home_refusal, home_reply, record_of, status_from_wire,
    status_to_wire,
};

use crate::engine::Entry;
use crate::record::{Spent, Status};
use crate::ride::std_persist::types::InboxEntry;
use crate::ride::std_provider::types::PromptDelta;
use crate::store::StoreError;
use chrono::{DateTime, Utc};
use std::path::Path;
use uuid::Uuid;

/// What this module asks the persistence module, and nothing else: the frame
/// goes out on the server channel and the typed `ServerResponse` comes back.
pub(crate) async fn call(request: &ServerRequest) -> Result<ServerReply, StoreError> {
    let frame = serde_json::to_vec(request)?;
    let answer = crate::network::call(SERVER_CHANNEL, &frame)
        .await
        .map_err(StoreError::Bus)?;
    let raw = answer.ok_or_else(|| {
        StoreError::Bus("nothing answered on the persistence channel".to_string())
    })?;
    match serde_json::from_slice::<ServerResponse>(&raw)? {
        ServerResponse::Ok(reply) => Ok(reply),
        ServerResponse::Err(failure) => Err(failure.into_store_error()),
    }
}

/// Emits one domain event on `ride-std::agent::event` for listeners (including
/// `ride-std-persist`'s projector) to consume synchronously in order.
async fn emit_event(event: &AgentEvent) -> Result<(), StoreError> {
    let frame = serde_json::to_vec(event)?;
    crate::network::call(AGENT_EVENT_CHANNEL, &frame)
        .await
        .map(|_| ())
        .map_err(StoreError::Bus)
}

fn entries(records: Vec<RecordEntry>) -> Result<Vec<Entry>, StoreError> {
    records.into_iter().map(entry_from_record).collect()
}

/// The history of one agent.
#[derive(Clone)]
pub struct History {
    agent_id: String,
}

impl History {
    /// Opens agent `agent_id`'s history, kept under `home`: the persistence
    /// module loads its snapshot and keeps it written from here on.
    ///
    /// An open during a lifecycle rebuild leaves a run in flight alone — the
    /// retiring instance may still be answering it — so the leftover draft a
    /// dead process left is dropped by a cold open only.
    pub async fn open(
        home: &Path,
        agent_id: &str,
        clear_writing: bool,
    ) -> Result<Self, StoreError> {
        call(&ServerRequest::Open(OpenRequest {
            agent_id: agent_id.to_string(),
            home: home.display().to_string(),
            clear_writing,
        }))
        .await?;
        Ok(Self {
            agent_id: agent_id.to_string(),
        })
    }

    /// Waits for every change so far to reach the snapshot on disk.
    pub async fn persisted(&self) {
        let _ = call(&ServerRequest::Flush(self.agent_id.clone())).await;
    }

    /// Releases the document and its writer: what a deleted agent leaves.
    pub async fn close(&self) {
        let _ = call(&ServerRequest::Close(self.agent_id.clone())).await;
    }

    /// Whether the conversation kept under `home` holds a run a dead process
    /// left busy: a boot's check, made over the snapshot without opening it.
    pub async fn needs_recovery_on_disk(home: &Path) -> bool {
        match call(&ServerRequest::NeedsRecovery(home.display().to_string())).await {
            Ok(reply) => reply.accepted.unwrap_or(false),
            Err(err) => {
                eprintln!(
                    "warning: {} was not read for recovery: {err}",
                    home.display()
                );
                false
            }
        }
    }

    /// What the agent goes on from: its last summary, the tail that summary
    /// kept, then everything written after it, oldest first. The persistence
    /// module has already folded the history the same way, so this is the one
    /// context a turn reads.
    pub async fn context(&self) -> Result<Vec<Entry>, StoreError> {
        let reply = self
            .read(ServerRead::Context(self.agent_id.clone()))
            .await?;
        entries(reply.records.unwrap_or_default())
    }

    /// When the conversation physically ends, in one read.
    pub async fn last_created_at(&self) -> Option<DateTime<Utc>> {
        self.read(ServerRead::LastCreatedAt(self.agent_id.clone()))
            .await
            .ok()
            .and_then(|reply| reply.at)
            .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
            .map(|dt| dt.with_timezone(&Utc))
    }

    pub async fn row_count(&self) -> usize {
        self.read(ServerRead::RowCount(self.agent_id.clone()))
            .await
            .ok()
            .and_then(|reply| reply.count)
            .unwrap_or_default() as usize
    }

    /// One row by its place in the document, read as the entry a caller
    /// speaks: the record it is kept as never leaves this module.
    pub async fn entry_at(&self, at: usize) -> Option<Entry> {
        self.read(ServerRead::RecordAt(RecordAtRead {
            agent_id: self.agent_id.clone(),
            at: at as u64,
        }))
        .await
        .ok()
        .and_then(|reply| reply.entry)
        .and_then(|record| entry_from_record(record).ok())
    }

    pub async fn entry_by_id(&self, id: Uuid) -> Option<Entry> {
        self.read(ServerRead::RecordById(RecordByIdRead {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        }))
        .await
        .ok()
        .and_then(|reply| reply.entry)
        .and_then(|record| entry_from_record(record).ok())
    }

    /// What the conversation says the agent is doing, or none when it has not
    /// said: what a screen opens on before any run has written a state.
    pub async fn state(&self) -> Option<Status> {
        self.read(ServerRead::State(self.agent_id.clone()))
            .await
            .ok()
            .and_then(|reply| reply.status)
            .map(status_from_wire)
    }

    pub async fn spent(&self) -> Spent {
        self.read(ServerRead::Spent(self.agent_id.clone()))
            .await
            .ok()
            .and_then(|reply| reply.spent)
            .unwrap_or_default()
    }

    pub async fn inbox(&self) -> Vec<InboxEntry> {
        self.read(ServerRead::Inbox(self.agent_id.clone()))
            .await
            .ok()
            .and_then(|reply| reply.inbox)
            .unwrap_or_default()
    }

    /// Adds `entry` and makes it the conversation's end.
    pub async fn insert(&self, entry: Entry) -> Result<(), StoreError> {
        emit_event(&AgentEvent::EntryAppended(RecordEvent {
            agent_id: self.agent_id.clone(),
            entry: record_of(&entry),
        }))
        .await
    }

    /// Writes `entry`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub async fn rewrite(&self, entry: &Entry) -> Result<(), StoreError> {
        emit_event(&AgentEvent::EntryRewritten(RecordEvent {
            agent_id: self.agent_id.clone(),
            entry: record_of(entry),
        }))
        .await
    }

    pub async fn set_state(&self, status: &Status) -> Result<(), StoreError> {
        emit_event(&AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: self.agent_id.clone(),
            status: status_to_wire(status),
        }))
        .await
    }

    pub async fn set_config(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), StoreError> {
        emit_event(&AgentEvent::ConfigChanged(ConfigChangedEvent {
            agent_id: self.agent_id.clone(),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        }))
        .await
    }

    /// Counts one recovery attempt, answering whether the breaker allows
    /// another.
    pub async fn record_recovery_attempt(&self, now_secs: i64) -> Result<bool, StoreError> {
        let reply = self
            .request(ServerRequest::RecordRecovery(RecordRecoveryRequest {
                agent_id: self.agent_id.clone(),
                now_secs,
            }))
            .await?;
        Ok(reply.accepted.unwrap_or(true))
    }

    pub async fn reset_recovery_attempts(&self) -> Result<(), StoreError> {
        emit_event(&AgentEvent::RecoveryReset(self.agent_id.clone())).await
    }

    pub async fn inbox_append(&self, entry: &InboxEntry) -> Result<(), StoreError> {
        emit_event(&AgentEvent::InboxQueued(InboxQueuedEvent {
            agent_id: self.agent_id.clone(),
            entry: entry.clone(),
        }))
        .await
    }

    pub async fn inbox_remove(&self, id: &str) -> Result<(), StoreError> {
        emit_event(&AgentEvent::InboxRemoved(InboxRemovedEvent {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        }))
        .await
    }

    /// Applies one increment of a stream to the record being written.
    pub async fn draft_apply(&self, delta: &PromptDelta) -> Result<(), StoreError> {
        emit_event(&AgentEvent::DraftDelta(DraftDeltaEvent {
            agent_id: self.agent_id.clone(),
            delta: delta.clone(),
        }))
        .await
    }

    /// Appends `chunk` to the output of the tool result answering `call_id`.
    pub async fn draft_output(&self, call_id: &str, chunk: &str) -> Result<(), StoreError> {
        emit_event(&AgentEvent::ToolOutput(ToolOutputEvent {
            agent_id: self.agent_id.clone(),
            call_id: call_id.to_string(),
            chunk: chunk.to_string(),
        }))
        .await
    }

    /// Stamps the moments a round's thought began and ended.
    pub async fn draft_thinking(
        &self,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        emit_event(&AgentEvent::ThinkingMarked(ThinkingMarkedEvent {
            agent_id: self.agent_id.clone(),
            started_at: started_at.map(|at| at.to_rfc3339()),
            ended_at: ended_at.map(|at| at.to_rfc3339()),
        }))
        .await
    }

    /// Ends the draft the stream was writing.
    pub async fn draft_end(&self) -> Result<(), StoreError> {
        emit_event(&AgentEvent::DraftEnded(self.agent_id.clone())).await
    }

    async fn read(&self, read: ServerRead) -> Result<ServerReply, StoreError> {
        self.request(ServerRequest::Read(read)).await
    }

    async fn request(&self, request: ServerRequest) -> Result<ServerReply, StoreError> {
        call(&request).await
    }
}

impl History {
    /// A handle that names `agent_id` without opening anything: what a unit
    /// test needs when it exercises the queue and never a document.
    #[cfg(test)]
    pub(crate) fn of_agent(agent_id: &str) -> Self {
        Self {
            agent_id: agent_id.to_string(),
        }
    }
}

pub(crate) async fn history_page(
    agent_id: &str,
    before: Option<&str>,
    limit: u32,
) -> Result<Vec<RecordEntry>, StoreError> {
    let reply = call(&ServerRequest::Read(ServerRead::Page(PageRead {
        agent_id: agent_id.to_string(),
        before: before.map(str::to_string),
        limit,
    })))
    .await?;
    Ok(reply.records.unwrap_or_default())
}

pub(crate) async fn close_agent_home(home: &Path) {
    let agent_id = home
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    History { agent_id }.close().await;
}

/// Where an agent's files live, asked by the persistence module for a
/// conversation nobody has opened here yet.
pub(crate) async fn agent_home(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let Ok(asked) = serde_json::from_slice::<HomeRequest>(&request) else {
        return Err("the agent-home request did not read".to_string());
    };
    let Some(agents) = crate::lifecycle::agents() else {
        return Err("the agent module is not ready".to_string());
    };
    match agents.store().agent_home(&asked.agent_id) {
        Some(home) => Ok(home_reply(&home)),
        None => Ok(home_refusal(Failure {
            code: "unknown_agent".into(),
            message: format!("agent `{}` is unknown", asked.agent_id),
            status: Some(404),
            detail: None,
        })),
    }
}
