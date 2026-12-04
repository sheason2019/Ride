//! One agent's history, as this module sees it: the rows it reads, and the
//! writes it asks for.
//!
//! The document itself — the Loro document, its snapshot, its stream — lives in
//! `ride-std-persist`. What stays here is the vocabulary a turn speaks: read the
//! context, append an entry, settle the one being written, say what the run is
//! doing. Every call is one request on the persistence module's channel; there
//! is no in-memory backend, because every caller in production has a document.
//!
//! A caller reads and writes [`Entry`]s; the row the document keeps is
//! [`Record`], and the conversion happens at this boundary, once.

pub(crate) mod wire;

pub(crate) use wire::{
    AGENT_EVENT_CHANNEL, AgentEvent, Failure, HOME_CHANNEL, HomeRequest, Record, SERVER_CHANNEL,
    ServerRead, ServerReply, ServerRequest, home_refusal, home_reply,
};

use crate::doc::InboxEntry;
use crate::doc::status::{Spent, Status};
use crate::engine::Entry;
use crate::ride::std_provider::types::PromptDelta;
use crate::store::StoreError;
use chrono::{DateTime, Utc};
use std::path::Path;
use uuid::Uuid;

#[derive(serde::Deserialize)]
struct ServerEnvelope {
    #[serde(flatten)]
    reply: ServerReply,
    #[serde(default)]
    error: Option<Failure>,
}

/// What this module asks the persistence module, and nothing else: the frame
/// goes out on the server channel and the reply under `response` comes back.
pub(crate) async fn call(request: &ServerRequest) -> Result<ServerReply, StoreError> {
    let frame = serde_json::to_vec(request)?;
    let answer = crate::network::call(SERVER_CHANNEL, &frame)
        .await
        .map_err(StoreError::Bus)?;
    let raw = answer.ok_or_else(|| {
        StoreError::Bus("nothing answered on the persistence channel".to_string())
    })?;
    let envelope: ServerEnvelope = serde_json::from_slice(&raw)?;
    if let Some(failure) = envelope.error {
        return Err(failure.into_store_error());
    }
    Ok(envelope.reply)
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

fn entries(records: Vec<Record>) -> Vec<Entry> {
    records.into_iter().map(Entry::from).collect()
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
        call(&ServerRequest::Open {
            agent_id: agent_id.to_string(),
            home: home.display().to_string(),
            clear_writing,
        })
        .await?;
        Ok(Self {
            agent_id: agent_id.to_string(),
        })
    }

    /// Waits for every change so far to reach the snapshot on disk.
    pub async fn persisted(&self) {
        let _ = call(&ServerRequest::Flush {
            agent_id: self.agent_id.clone(),
        })
        .await;
    }

    /// Releases the document and its writer: what a deleted agent leaves.
    pub async fn close(&self) {
        let _ = call(&ServerRequest::Close {
            agent_id: self.agent_id.clone(),
        })
        .await;
    }

    /// Whether the conversation kept under `home` holds a run a dead process
    /// left busy: a boot's check, made over the snapshot without opening it.
    pub async fn needs_recovery_on_disk(home: &Path) -> bool {
        match call(&ServerRequest::NeedsRecovery {
            home: home.display().to_string(),
        })
        .await
        {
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
            .read(ServerRead::Context {
                agent_id: self.agent_id.clone(),
            })
            .await?;
        Ok(entries(reply.records.unwrap_or_default()))
    }

    /// When the conversation physically ends, in one read.
    pub async fn last_created_at(&self) -> Option<DateTime<Utc>> {
        self.read(ServerRead::LastCreatedAt {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.at)
    }

    pub async fn row_count(&self) -> usize {
        self.read(ServerRead::RowCount {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.count)
        .unwrap_or_default()
    }

    /// One row by its place in the document, read as the entry a caller
    /// speaks: the record it is kept as never leaves this module.
    pub async fn entry_at(&self, at: usize) -> Option<Entry> {
        self.read(ServerRead::RecordAt {
            agent_id: self.agent_id.clone(),
            at,
        })
        .await
        .ok()
        .and_then(|reply| reply.record)
        .map(Entry::from)
    }

    pub async fn entry_by_id(&self, id: Uuid) -> Option<Entry> {
        self.read(ServerRead::RecordById {
            agent_id: self.agent_id.clone(),
            id,
        })
        .await
        .ok()
        .and_then(|reply| reply.record)
        .map(Entry::from)
    }

    /// What the conversation says the agent is doing, or none when it has not
    /// said: what a screen opens on before any run has written a state.
    pub async fn state(&self) -> Option<Status> {
        self.read(ServerRead::State {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.status)
    }

    pub async fn spent(&self) -> Spent {
        self.read(ServerRead::Spent {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.spent)
        .unwrap_or_default()
    }

    pub async fn inbox(&self) -> Vec<InboxEntry> {
        self.read(ServerRead::Inbox {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.inbox)
        .unwrap_or_default()
    }

    /// Adds `entry` and makes it the conversation's end.
    pub async fn insert(&self, entry: Entry) -> Result<(), StoreError> {
        emit_event(&AgentEvent::EntryAppended {
            agent_id: self.agent_id.clone(),
            record: Box::new(Record::of(&entry)),
        })
        .await
    }

    /// Writes `entry`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub async fn rewrite(&self, entry: &Entry) -> Result<(), StoreError> {
        emit_event(&AgentEvent::EntryRewritten {
            agent_id: self.agent_id.clone(),
            record: Box::new(Record::of(entry)),
        })
        .await
    }

    pub async fn set_state(&self, status: &Status) -> Result<(), StoreError> {
        emit_event(&AgentEvent::StatusChanged {
            agent_id: self.agent_id.clone(),
            status: status.clone(),
        })
        .await
    }

    pub async fn set_config(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), StoreError> {
        emit_event(&AgentEvent::ConfigChanged {
            agent_id: self.agent_id.clone(),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        })
        .await
    }

    /// Counts one recovery attempt, answering whether the breaker allows
    /// another.
    pub async fn record_recovery_attempt(&self, now_secs: i64) -> Result<bool, StoreError> {
        let reply = self
            .request(ServerRequest::RecordRecovery {
                agent_id: self.agent_id.clone(),
                now_secs,
            })
            .await?;
        Ok(reply.accepted.unwrap_or(true))
    }

    pub async fn reset_recovery_attempts(&self) -> Result<(), StoreError> {
        emit_event(&AgentEvent::RecoveryReset {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    pub async fn inbox_append(&self, entry: &InboxEntry) -> Result<(), StoreError> {
        emit_event(&AgentEvent::InboxQueued {
            agent_id: self.agent_id.clone(),
            entry: Box::new(entry.clone()),
        })
        .await
    }

    pub async fn inbox_remove(&self, id: &str) -> Result<(), StoreError> {
        emit_event(&AgentEvent::InboxRemoved {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        })
        .await
    }

    /// Applies one increment of a stream to the record being written.
    pub async fn draft_apply(&self, delta: &PromptDelta) -> Result<(), StoreError> {
        emit_event(&AgentEvent::DraftDelta {
            agent_id: self.agent_id.clone(),
            delta: Box::new(delta.clone()),
        })
        .await
    }

    /// Appends `chunk` to the output of the tool result answering `call_id`.
    pub async fn draft_output(&self, call_id: &str, chunk: &str) -> Result<(), StoreError> {
        emit_event(&AgentEvent::ToolOutput {
            agent_id: self.agent_id.clone(),
            call_id: call_id.to_string(),
            chunk: chunk.to_string(),
        })
        .await
    }

    /// Stamps the moments a round's thought began and ended.
    pub async fn draft_thinking(
        &self,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        emit_event(&AgentEvent::ThinkingMarked {
            agent_id: self.agent_id.clone(),
            started_at,
            ended_at,
        })
        .await
    }

    /// Ends the draft the stream was writing.
    pub async fn draft_end(&self) -> Result<(), StoreError> {
        emit_event(&AgentEvent::DraftEnded {
            agent_id: self.agent_id.clone(),
        })
        .await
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
        None => Ok(home_refusal(&Failure {
            code: "unknown_agent".into(),
            message: format!("agent `{}` is unknown", asked.agent_id),
            status: Some(404),
            detail: None,
        })),
    }
}
