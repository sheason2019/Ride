//! One agent's history, as this module sees it: the rows it reads, and the
//! writes it asks for.
//!
//! The document itself — the Loro document, its snapshot, its stream — lives in
//! `ride-std-persist`. What stays here is the vocabulary a turn speaks: read the
//! context, append a record, settle the one being written, say what the run is
//! doing. Every call is one request on the persistence module's channel; there
//! is no in-memory backend, because every caller in production has a document.

use crate::doc::model::prompts;
use crate::doc::{InboxEntry, status::Spent, status::Status};
use crate::ride::std_provider::types::PromptDelta;
use crate::rpc::{self, ExtStateRequest, ServerRead, ServerReply, ServerRequest, ServerWrite};
use crate::store::StoreError;
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};
use uuid::Uuid;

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
        rpc::call(&ServerRequest::Open {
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
        let _ = rpc::call(&ServerRequest::Flush {
            agent_id: self.agent_id.clone(),
        })
        .await;
    }

    /// Releases the document and its writer: what a deleted agent leaves.
    pub async fn close(&self) {
        let _ = rpc::call(&ServerRequest::Close {
            agent_id: self.agent_id.clone(),
        })
        .await;
    }

    /// Whether the conversation kept under `home` holds a run a dead process
    /// left busy: a boot's check, made over the snapshot without opening it.
    pub async fn needs_recovery_on_disk(home: &Path) -> bool {
        match rpc::call(&ServerRequest::NeedsRecovery {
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

    /// Compacts and flushes this conversation, then answers where the snapshot
    /// file is: an export reads it there rather than carrying it across the bus.
    pub async fn snapshot_file(&self) -> Result<PathBuf, StoreError> {
        let reply = self
            .request(ServerRequest::SnapshotFile {
                agent_id: self.agent_id.clone(),
            })
            .await?;
        rpc::snapshot_path(&reply)
    }

    /// Lands the snapshot at `path` as the conversation kept under `home`:
    /// what a bundle import leaves, its self included.
    pub async fn import_snapshot(home: &Path, path: &Path) -> Result<(), StoreError> {
        rpc::call(&ServerRequest::ImportSnapshot {
            home: home.display().to_string(),
            path: path.display().to_string(),
        })
        .await?;
        Ok(())
    }

    /// At most `limit` records of the conversation, oldest first: those just
    /// before `before`, or the last ones without it. A cursor naming no record
    /// is refused the way the document refuses it.
    pub async fn page(
        &self,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<prompts::Model>, StoreError> {
        let reply = self
            .read(ServerRead::Page {
                agent_id: self.agent_id.clone(),
                before,
                limit,
            })
            .await?;
        Ok(reply.records.unwrap_or_default())
    }

    /// What the agent goes on from: its last summary, the tail that summary
    /// kept, then everything written after it, oldest first.
    pub async fn context(&self) -> Result<Vec<prompts::Model>, StoreError> {
        let reply = self
            .read(ServerRead::Context {
                agent_id: self.agent_id.clone(),
            })
            .await?;
        Ok(reply.records.unwrap_or_default())
    }

    /// The record the conversation physically ends at.
    pub async fn last_id(&self) -> Option<Uuid> {
        self.read(ServerRead::LastId {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.id)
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

    pub async fn record_at(&self, at: usize) -> Option<prompts::Model> {
        self.read(ServerRead::RecordAt {
            agent_id: self.agent_id.clone(),
            at,
        })
        .await
        .ok()
        .and_then(|reply| reply.record)
    }

    pub async fn record_by_id(&self, id: Uuid) -> Option<prompts::Model> {
        self.read(ServerRead::RecordById {
            agent_id: self.agent_id.clone(),
            id,
        })
        .await
        .ok()
        .and_then(|reply| reply.record)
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

    /// The model and effort the conversation was last settled on.
    pub async fn config(&self) -> (Option<String>, Option<String>) {
        self.read(ServerRead::Config {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.config)
        .unwrap_or((None, None))
    }

    /// Whether the conversation names a model at all: what tells a config that
    /// was settled from one that was never written.
    pub async fn has_config(&self) -> bool {
        self.read(ServerRead::Config {
            agent_id: self.agent_id.clone(),
        })
        .await
        .ok()
        .and_then(|reply| reply.accepted)
        .unwrap_or(false)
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

    /// Adds `record` and makes it the conversation's end.
    pub async fn insert(&self, record: prompts::Model) -> Result<(), StoreError> {
        self.write(ServerWrite::Append {
            agent_id: self.agent_id.clone(),
            record: Box::new(record),
        })
        .await
    }

    /// Writes `record`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub async fn rewrite(&self, record: prompts::Model) -> Result<(), StoreError> {
        self.write(ServerWrite::Rewrite {
            agent_id: self.agent_id.clone(),
            record: Box::new(record),
        })
        .await
    }

    pub async fn set_state(&self, status: &Status) -> Result<(), StoreError> {
        self.write(ServerWrite::SetState {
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
        self.write(ServerWrite::SetConfig {
            agent_id: self.agent_id.clone(),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        })
        .await
    }

    /// Counts one recovery attempt, answering whether the breaker allows
    /// another.
    pub async fn record_recovery_attempt(&self, now_secs: i64) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::RecordRecovery {
            agent_id: self.agent_id.clone(),
            now_secs,
        })
        .await
    }

    pub async fn reset_recovery_attempts(&self) -> Result<(), StoreError> {
        self.write(ServerWrite::ResetRecovery {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    /// Marks the inbox entry `id` as taken in, answering whether the mark
    /// landed: an entry a take-back removed while its take-in held it takes no
    /// mark.
    pub async fn inbox_mark_taken(&self, id: &str) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::InboxMarkTaken {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        })
        .await
    }

    pub async fn inbox_remove(&self, id: &str) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::InboxRemove {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        })
        .await
    }

    /// Clears every taken mark: what a boot does so a turn taken in but never
    /// recorded waits again rather than vanishing with the mark.
    pub async fn inbox_release_taken(&self) -> Result<(), StoreError> {
        self.write(ServerWrite::InboxReleaseTaken {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    pub async fn ext_get(&self, namespace: &str) -> Option<serde_json::Value> {
        rpc::call(&ServerRequest::ExtState(ExtStateRequest::Get {
            agent_id: self.agent_id.clone(),
            namespace: namespace.to_string(),
        }))
        .await
        .ok()?
        .value_json
        .and_then(|json| serde_json::from_str(&json).ok())
    }

    pub async fn ext_set(
        &self,
        namespace: &str,
        value: &serde_json::Value,
    ) -> Result<(), StoreError> {
        rpc::call(&ServerRequest::ExtState(ExtStateRequest::Set {
            agent_id: self.agent_id.clone(),
            namespace: namespace.to_string(),
            value_json: value.to_string(),
        }))
        .await
        .map(|_| ())
    }

    pub async fn ext_delete(&self, namespace: &str) -> Result<(), StoreError> {
        rpc::call(&ServerRequest::ExtState(ExtStateRequest::Delete {
            agent_id: self.agent_id.clone(),
            namespace: namespace.to_string(),
        }))
        .await
        .map(|_| ())
    }

    /// Applies one increment of a stream to the record being written.
    pub async fn draft_apply(&self, delta: &PromptDelta) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::DraftApply {
            agent_id: self.agent_id.clone(),
            delta: Box::new(delta.clone()),
        })
        .await
    }

    /// Appends `chunk` to the output of the tool result answering `call_id`.
    pub async fn draft_output(&self, call_id: &str, chunk: &str) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::DraftOutput {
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
    ) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::DraftThinking {
            agent_id: self.agent_id.clone(),
            started_at,
            ended_at,
        })
        .await
    }

    /// Ends the draft the stream was writing.
    pub async fn draft_end(&self) -> Result<bool, StoreError> {
        self.write_accepted(ServerWrite::DraftEnd {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    async fn write(&self, write: ServerWrite) -> Result<(), StoreError> {
        self.write_accepted(write).await.map(|_| ())
    }

    /// Applies one write, answering what it came to where the write says
    /// something: whether a mark landed, whether the breaker allows another.
    async fn write_accepted(&self, write: ServerWrite) -> Result<bool, StoreError> {
        let reply = self.request(ServerRequest::Write(write)).await?;
        Ok(reply.accepted.unwrap_or(true))
    }

    async fn read(&self, read: ServerRead) -> Result<ServerReply, StoreError> {
        self.request(ServerRequest::Read(read)).await
    }

    async fn request(&self, request: ServerRequest) -> Result<ServerReply, StoreError> {
        rpc::call(&request).await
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

/// Releases the document a cold agent keeps, without opening anything else about
/// it: what a delete leaves when no runtime of the agent stands. A close on a
/// conversation nobody opened is a no-op in the persistence module, so this
/// costs one frame and no snapshot.
pub(crate) async fn close_cold_document(home: &std::path::Path) {
    let agent_id = home
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    History { agent_id }.close().await;
}
