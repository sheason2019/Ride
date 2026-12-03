//! One agent's history, as this module sees it: the rows it reads, and the
//! writes it asks for.
//!
//! The document itself — the Loro document, its snapshot, its stream — lives in
//! `ride-std-persist` now. What stays here is the vocabulary a turn speaks: read
//! the context, append a record, settle the one being written, say what the run
//! is doing. A history over a record list is the other backend: the same
//! vocabulary over rows in memory, for a caller that has records in hand and no
//! agent opened — a turn a boot repaired, under test.

use crate::doc::error::RideError;
use crate::doc::rpc::{self, ExtStateRequest, ServerRead, ServerReply, ServerRequest, ServerWrite};
use crate::doc::status::{Spent, Status};
use crate::doc::store::model::prompts;
use crate::doc::{InboxEntry, prompt};
use crate::ride::std_provider::types::{ContentBlock, PromptDelta, ToolResultBlock};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Which document a history speaks to.
#[derive(Clone)]
enum Backend {
    /// The persistence module's document for `agent_id`: every read and write
    /// is one request on its channel.
    Remote(String),
    /// Rows held in memory: no document, no directory, no snapshot.
    Memory(Arc<Mutex<Memory>>),
}

/// The history of one agent.
#[derive(Clone)]
pub struct History {
    agent_id: String,
    backend: Backend,
}

impl History {
    /// A history over in-memory records, for a caller that has records and no
    /// agent opened: no file, no document, no writer.
    pub fn from_records(agent_id: &str, records: &[prompts::Model]) -> Result<Self, RideError> {
        Ok(Self {
            agent_id: agent_id.to_string(),
            backend: Backend::Memory(Arc::new(Mutex::new(Memory::of(records)))),
        })
    }

    /// Opens agent `agent_id`'s history, kept under `home`: the persistence
    /// module loads its snapshot and keeps it written from here on.
    ///
    /// An open during a lifecycle rebuild leaves a run in flight alone — the
    /// retiring instance may still be answering it — so the leftover draft a
    /// dead process left is dropped by a cold open only.
    pub async fn open(home: &Path, agent_id: &str) -> Result<Self, RideError> {
        rpc::call(&ServerRequest::Open {
            agent_id: agent_id.to_string(),
            home: home.display().to_string(),
            clear_writing: !crate::server::is_reopening(),
        })
        .await?;
        Ok(Self {
            agent_id: agent_id.to_string(),
            backend: Backend::Remote(agent_id.to_string()),
        })
    }

    /// Where a conversation's snapshot lives, inside its agent's own
    /// directory: the one path a caller outside this module spells.
    pub fn conversation(home: &Path) -> PathBuf {
        home.join("conversation")
    }

    /// Waits for every change so far to reach the snapshot on disk.
    pub async fn persisted(&self) {
        match &self.backend {
            Backend::Remote(agent_id) => {
                let _ = rpc::call(&ServerRequest::Flush {
                    agent_id: agent_id.clone(),
                })
                .await;
            }
            Backend::Memory(_) => {}
        }
    }

    /// Releases the document and its writer: what a deleted agent leaves.
    pub async fn close(&self) {
        if let Backend::Remote(agent_id) = &self.backend {
            let _ = rpc::call(&ServerRequest::Close {
                agent_id: agent_id.clone(),
            })
            .await;
        }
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
    pub async fn snapshot_file(&self) -> Result<PathBuf, RideError> {
        let reply = self
            .request(ServerRequest::SnapshotFile {
                agent_id: self.agent_id.clone(),
            })
            .await?;
        rpc::snapshot_path(&reply)
    }

    /// Lands the snapshot at `path` as the conversation kept under `home`:
    /// what a bundle import leaves, its self included.
    pub async fn import_snapshot(home: &Path, path: &Path) -> Result<(), RideError> {
        rpc::call(&ServerRequest::ImportSnapshot {
            home: home.display().to_string(),
            path: path.display().to_string(),
        })
        .await?;
        Ok(())
    }

    /// At most `limit` records of the conversation, oldest first: those just
    /// before `before`, or the last ones without it. A cursor naming no record
    /// is refused the way the document refuses it, so a caller cannot tell a
    /// record list from a snapshot by what a malformed page does.
    pub async fn page(
        &self,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<prompts::Model>, RideError> {
        let unknown = || RideError::UnknownRecord {
            agent_id: self.agent_id.clone(),
            id: before.unwrap_or_default(),
        };
        match &self.backend {
            Backend::Memory(memory) => {
                let held = hold(memory);
                let end = match before {
                    Some(id) => held
                        .records
                        .iter()
                        .position(|record| record.id == id)
                        .ok_or_else(unknown)?,
                    None => held.records.len(),
                };
                Ok(held.records[end.saturating_sub(limit as usize)..end].to_vec())
            }
            Backend::Remote(agent_id) => {
                let reply = self
                    .read(ServerRead::Page {
                        agent_id: agent_id.clone(),
                        before,
                        limit,
                    })
                    .await?;
                Ok(reply.records.unwrap_or_default())
            }
        }
    }

    /// What the agent goes on from: its last summary, the tail that summary
    /// kept, then everything written after it, oldest first.
    pub async fn context(&self) -> Result<Vec<prompts::Model>, RideError> {
        match &self.backend {
            Backend::Memory(memory) => Ok(prompt::context_slice(&hold(memory).records)),
            Backend::Remote(agent_id) => {
                let reply = self
                    .read(ServerRead::Context {
                        agent_id: agent_id.clone(),
                    })
                    .await?;
                Ok(reply.records.unwrap_or_default())
            }
        }
    }

    /// The record the conversation physically ends at: the row a new record
    /// follows, whether or not a summary kept it in context.
    pub async fn last_id(&self) -> Option<Uuid> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).records.last().map(|record| record.id),
            Backend::Remote(agent_id) => self
                .read(ServerRead::LastId {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.id),
        }
    }

    /// When the conversation physically ends, in one read.
    pub async fn last_created_at(&self) -> Option<DateTime<Utc>> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).records.last().map(|record| record.created_at),
            Backend::Remote(agent_id) => self
                .read(ServerRead::LastCreatedAt {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.at),
        }
    }

    pub async fn row_count(&self) -> usize {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).records.len(),
            Backend::Remote(agent_id) => self
                .read(ServerRead::RowCount {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.count)
                .unwrap_or_default(),
        }
    }

    pub async fn record_at(&self, at: usize) -> Option<prompts::Model> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).records.get(at).cloned(),
            Backend::Remote(agent_id) => self
                .read(ServerRead::RecordAt {
                    agent_id: agent_id.clone(),
                    at,
                })
                .await
                .ok()
                .and_then(|reply| reply.record),
        }
    }

    pub async fn record_by_id(&self, id: Uuid) -> Option<prompts::Model> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).find(id),
            Backend::Remote(agent_id) => self
                .read(ServerRead::RecordById {
                    agent_id: agent_id.clone(),
                    id,
                })
                .await
                .ok()
                .and_then(|reply| reply.record),
        }
    }

    /// What the conversation says the agent is doing, or none when it has not
    /// said: what a screen opens on before any run has written a state.
    pub async fn state(&self) -> Option<Status> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).status.clone(),
            Backend::Remote(agent_id) => self
                .read(ServerRead::State {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.status),
        }
    }

    pub async fn spent(&self) -> Spent {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).spent,
            Backend::Remote(agent_id) => self
                .read(ServerRead::Spent {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.spent)
                .unwrap_or_default(),
        }
    }

    /// The model and effort the conversation was last settled on.
    pub async fn config(&self) -> (Option<String>, Option<String>) {
        match &self.backend {
            Backend::Memory(memory) => {
                let memory = hold(memory);
                (memory.model.clone(), memory.effort.clone())
            }
            Backend::Remote(agent_id) => self
                .read(ServerRead::Config {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.config)
                .unwrap_or((None, None)),
        }
    }

    /// Whether the conversation names a model at all: what tells a config that
    /// was settled from one that was never written.
    pub async fn has_config(&self) -> bool {
        match &self.backend {
            Backend::Memory(memory) => {
                let memory = hold(memory);
                memory.model.is_some() || memory.effort.is_some()
            }
            Backend::Remote(agent_id) => self
                .read(ServerRead::Config {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.accepted)
                .unwrap_or(false),
        }
    }

    pub async fn inbox(&self) -> Vec<InboxEntry> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).inbox.clone(),
            Backend::Remote(agent_id) => self
                .read(ServerRead::Inbox {
                    agent_id: agent_id.clone(),
                })
                .await
                .ok()
                .and_then(|reply| reply.inbox)
                .unwrap_or_default(),
        }
    }

    /// Adds `record` and makes it the conversation's end.
    pub async fn insert(&self, record: prompts::Model) -> Result<(), RideError> {
        self.write(ServerWrite::Append {
            agent_id: self.agent_id.clone(),
            record: Box::new(record),
        })
        .await
    }

    /// Writes `record`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub async fn rewrite(&self, record: prompts::Model) -> Result<(), RideError> {
        self.write(ServerWrite::Rewrite {
            agent_id: self.agent_id.clone(),
            record: Box::new(record),
        })
        .await
    }

    pub async fn set_state(&self, status: &Status) -> Result<(), RideError> {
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
    ) -> Result<(), RideError> {
        self.write(ServerWrite::SetConfig {
            agent_id: self.agent_id.clone(),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        })
        .await
    }

    /// Counts one recovery attempt, answering whether the breaker allows
    /// another.
    pub async fn record_recovery_attempt(&self, now_secs: i64) -> Result<bool, RideError> {
        self.write_accepted(ServerWrite::RecordRecovery {
            agent_id: self.agent_id.clone(),
            now_secs,
        })
        .await
    }

    pub async fn reset_recovery_attempts(&self) -> Result<(), RideError> {
        self.write(ServerWrite::ResetRecovery {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    /// Marks the inbox entry `id` as taken in, answering whether the mark
    /// landed: an entry a take-back removed while its take-in held it takes no
    /// mark.
    pub async fn inbox_mark_taken(&self, id: &str) -> Result<bool, RideError> {
        self.write_accepted(ServerWrite::InboxMarkTaken {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        })
        .await
    }

    pub async fn inbox_remove(&self, id: &str) -> Result<bool, RideError> {
        self.write_accepted(ServerWrite::InboxRemove {
            agent_id: self.agent_id.clone(),
            id: id.to_string(),
        })
        .await
    }

    /// Clears every taken mark: what a boot does so a turn taken in but never
    /// recorded waits again rather than vanishing with the mark.
    pub async fn inbox_release_taken(&self) -> Result<(), RideError> {
        self.write(ServerWrite::InboxReleaseTaken {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    pub async fn ext_get(&self, namespace: &str) -> Option<serde_json::Value> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).extensions.get(namespace).cloned(),
            Backend::Remote(agent_id) => {
                rpc::call(&ServerRequest::ExtState(ExtStateRequest::Get {
                    agent_id: agent_id.clone(),
                    namespace: namespace.to_string(),
                }))
                .await
                .ok()?
                .value_json
                .and_then(|json| serde_json::from_str(&json).ok())
            }
        }
    }

    pub async fn ext_set(
        &self,
        namespace: &str,
        value: &serde_json::Value,
    ) -> Result<(), RideError> {
        match &self.backend {
            Backend::Memory(memory) => {
                hold(memory)
                    .extensions
                    .insert(namespace.to_string(), value.clone());
                Ok(())
            }
            Backend::Remote(agent_id) => {
                rpc::call(&ServerRequest::ExtState(ExtStateRequest::Set {
                    agent_id: agent_id.clone(),
                    namespace: namespace.to_string(),
                    value_json: value.to_string(),
                }))
                .await
                .map(|_| ())
            }
        }
    }

    pub async fn ext_delete(&self, namespace: &str) -> Result<(), RideError> {
        match &self.backend {
            Backend::Memory(memory) => {
                hold(memory).extensions.remove(namespace);
                Ok(())
            }
            Backend::Remote(agent_id) => {
                rpc::call(&ServerRequest::ExtState(ExtStateRequest::Delete {
                    agent_id: agent_id.clone(),
                    namespace: namespace.to_string(),
                }))
                .await
                .map(|_| ())
            }
        }
    }

    /// Applies one increment of a stream to the record being written.
    pub async fn draft_apply(&self, delta: &PromptDelta) -> Result<bool, RideError> {
        self.write_accepted(ServerWrite::DraftApply {
            agent_id: self.agent_id.clone(),
            delta: Box::new(delta.clone()),
        })
        .await
    }

    /// Appends `chunk` to the output of the tool result answering `call_id`.
    pub async fn draft_output(&self, call_id: &str, chunk: &str) -> Result<bool, RideError> {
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
    ) -> Result<bool, RideError> {
        self.write_accepted(ServerWrite::DraftThinking {
            agent_id: self.agent_id.clone(),
            started_at,
            ended_at,
        })
        .await
    }

    /// Ends the draft the stream was writing.
    pub async fn draft_end(&self) -> Result<bool, RideError> {
        self.write_accepted(ServerWrite::DraftEnd {
            agent_id: self.agent_id.clone(),
        })
        .await
    }

    async fn write(&self, write: ServerWrite) -> Result<(), RideError> {
        self.write_accepted(write).await.map(|_| ())
    }

    /// Applies one write, answering what it came to where the write says
    /// something: whether a mark landed, whether the breaker allows another.
    async fn write_accepted(&self, write: ServerWrite) -> Result<bool, RideError> {
        match &self.backend {
            Backend::Memory(memory) => hold(memory).apply(write),
            Backend::Remote(_) => {
                let reply = self.request(ServerRequest::Write(write)).await?;
                Ok(reply.accepted.unwrap_or(true))
            }
        }
    }

    async fn read(&self, read: ServerRead) -> Result<ServerReply, RideError> {
        self.request(ServerRequest::Read(read)).await
    }

    async fn request(&self, request: ServerRequest) -> Result<ServerReply, RideError> {
        match &self.backend {
            Backend::Remote(_) => rpc::call(&request).await,
            Backend::Memory(_) => Err(RideError::Bus(format!(
                "`{}` holds no document to ask",
                self.agent_id
            ))),
        }
    }
}

/// A conversation held as rows, with no document: what a caller that has
/// records in hand and no agent opened speaks to.
struct Memory {
    records: Vec<prompts::Model>,
    status: Option<Status>,
    spent: Spent,
    model: Option<String>,
    effort: Option<String>,
    inbox: Vec<InboxEntry>,
    extensions: serde_json::Map<String, serde_json::Value>,
    /// Recovery attempts inside the current window, and when that window
    /// opened — the breaker the document keeps beside its state.
    recovery: (u32, Option<i64>),
    /// The record a draft is writing.
    open: Option<usize>,
}

/// The rows behind the lock: a poisoned lock still holds the rows a caller put
/// there, so it is taken rather than refused.
fn hold(memory: &Arc<Mutex<Memory>>) -> std::sync::MutexGuard<'_, Memory> {
    memory.lock().unwrap_or_else(|e| e.into_inner())
}

impl Memory {
    fn of(records: &[prompts::Model]) -> Self {
        Self {
            records: records.to_vec(),
            status: None,
            spent: Spent::default(),
            model: None,
            effort: None,
            inbox: Vec::new(),
            extensions: serde_json::Map::new(),
            recovery: (0, None),
            open: None,
        }
    }

    fn find(&self, id: Uuid) -> Option<prompts::Model> {
        self.records.iter().find(|record| record.id == id).cloned()
    }

    /// Applies one write the way the document would: the same rules, so a
    /// caller cannot tell a record list from a snapshot by what its writes do.
    fn apply(&mut self, write: ServerWrite) -> Result<bool, RideError> {
        match write {
            ServerWrite::Append { record, .. } => {
                self.count_spent(&record);
                self.records.push(*record);
                Ok(true)
            }
            ServerWrite::Rewrite { record, .. } => {
                let record = *record;
                let before = self.records.iter().position(|held| held.id == record.id);
                let Some(at) = before else {
                    return Ok(false);
                };
                // The row being settled was counted while it was `writing`;
                // only its settled usage counts, exactly as the document does
                // it.
                let previous = std::mem::replace(&mut self.records[at], record);
                let _ = previous;
                let settled = self.records[at].clone();
                self.count_spent(&settled);
                Ok(true)
            }
            ServerWrite::DraftApply { delta, .. } => Ok(self.draft_apply(&delta)),
            ServerWrite::DraftOutput { call_id, chunk, .. } => {
                Ok(self.draft_output(&call_id, &chunk))
            }
            ServerWrite::DraftThinking {
                started_at,
                ended_at,
                ..
            } => Ok(self.draft_thinking(started_at, ended_at)),
            ServerWrite::DraftEnd { .. } | ServerWrite::ClearWriting { .. } => {
                Ok(self.open.take().is_some())
            }
            ServerWrite::SetState { status, .. } => {
                self.status = Some(status);
                Ok(true)
            }
            ServerWrite::SetConfig { model, effort, .. } => {
                self.model = model;
                self.effort = effort;
                Ok(true)
            }
            ServerWrite::RecordRecovery { now_secs, .. } => {
                let (count, window) = self.recovery;
                match window {
                    Some(at) if now_secs - at <= crate::doc::RECOVERY_WINDOW_SECS => {
                        if count >= crate::doc::RECOVERY_MAX_ATTEMPTS {
                            return Ok(false);
                        }
                        self.recovery = (count + 1, Some(at));
                    }
                    _ => self.recovery = (1, Some(now_secs)),
                }
                Ok(true)
            }
            ServerWrite::ResetRecovery { .. } => {
                self.recovery = (0, None);
                Ok(true)
            }
            ServerWrite::InboxMarkTaken { id, .. } => Ok(self.inbox_mark_taken(&id)),
            ServerWrite::InboxReleaseTaken { .. } => {
                for entry in &mut self.inbox {
                    entry.taken = None;
                }
                Ok(true)
            }
            ServerWrite::InboxRemove { id, .. } => Ok(self.inbox_remove(&id)),
        }
    }

    fn count_spent(&mut self, record: &prompts::Model) {
        if record.state == crate::doc::State::Writing {
            return;
        }
        let Some(usage) = record.usage() else {
            return;
        };
        self.spent.add(usage);
    }

    fn inbox_mark_taken(&mut self, id: &str) -> bool {
        let Some(entry) = self
            .inbox
            .iter_mut()
            .find(|entry| entry.id.to_string() == id)
        else {
            return false;
        };
        if entry.taken.is_some() {
            return false;
        }
        entry.taken = Some(Utc::now());
        true
    }

    fn inbox_remove(&mut self, id: &str) -> bool {
        let before = self.inbox.len();
        self.inbox.retain(|entry| entry.id.to_string() != id);
        self.inbox.len() != before
    }

    /// The record a draft is writing: the newest one the document would say is
    /// being written, opened lazily so a stream of tokens does not look its
    /// place up again.
    fn open_record(&mut self) -> Option<usize> {
        if let Some(at) = self.open.filter(|at| *at < self.records.len()) {
            return Some(at);
        }
        let found = (0..self.records.len())
            .rev()
            .find(|at| self.records[*at].state == crate::doc::State::Writing)?;
        self.open = Some(found);
        Some(found)
    }

    fn draft_apply(&mut self, delta: &PromptDelta) -> bool {
        match delta {
            PromptDelta::Text(more) => self.stream("text", more),
            PromptDelta::Thinking(more) => self.stream("thinking", &more.text),
            _ => false,
        }
    }

    /// Appends to the block the stream is in, opening one of its own only when
    /// the last block is not the same kind.
    fn stream(&mut self, kind: &str, more: &str) -> bool {
        let Some(at) = self.open_record() else {
            return false;
        };
        let blocks = match &mut self.records[at].prompt {
            prompt::Prompt::Provider(prompt) => &mut prompt.content,
            prompt::Prompt::Compaction(compaction) => &mut compaction.content,
            prompt::Prompt::Notice(_) => return false,
        };
        match (kind, blocks.last_mut()) {
            ("text", Some(ContentBlock::Text(text))) => {
                text.push_str(more);
                return true;
            }
            ("thinking", Some(ContentBlock::Thinking(thinking))) => {
                thinking.text.push_str(more);
                return true;
            }
            _ => {}
        }
        blocks.push(match kind {
            "thinking" => ContentBlock::Thinking(crate::ride::std_provider::types::Thinking {
                text: more.to_string(),
                signature: None,
            }),
            _ => ContentBlock::Text(more.to_string()),
        });
        true
    }

    /// Appends to the output of the tool result answering `call_id`, found by
    /// its id so two concurrent calls keep their own blocks.
    fn draft_output(&mut self, call_id: &str, chunk: &str) -> bool {
        let found = (0..self.records.len()).rev().find(|at| {
            let record = &self.records[*at];
            record.state == crate::doc::State::Writing
                && tool_result_of(record).is_some_and(|result| result.tool_use_id == call_id)
        });
        let Some(at) = found else {
            return false;
        };
        self.open = Some(at);
        let prompt::Prompt::Provider(prompt) = &mut self.records[at].prompt else {
            return false;
        };
        let Some(ContentBlock::ToolResult(result)) = prompt.content.first_mut() else {
            return false;
        };
        match result.content.last_mut() {
            Some(ToolResultBlock::Text(text)) => text.push_str(chunk),
            _ => result
                .content
                .push(ToolResultBlock::Text(chunk.to_string())),
        }
        true
    }

    fn draft_thinking(
        &mut self,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    ) -> bool {
        let Some(at) = self.open_record() else {
            return false;
        };
        let record = &mut self.records[at];
        let mut written = false;
        if let Some(started) = started_at {
            record.thinking_started_at = Some(started);
            written = true;
        }
        if let Some(ended) = ended_at {
            record.thinking_ended_at = Some(ended);
            written = true;
        }
        written
    }
}

fn tool_result_of(
    record: &prompts::Model,
) -> Option<&crate::ride::std_provider::types::ToolResult> {
    let prompt::Prompt::Provider(prompt) = &record.prompt else {
        return None;
    };
    match prompt.content.first()? {
        ContentBlock::ToolResult(result) => Some(result),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt, Role};

    fn record(state: crate::doc::State, text: &str, usage: Option<u32>) -> prompts::Model {
        prompts::Model {
            id: Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt: prompt::Prompt::Provider(CorePrompt::new(
                Role::Assistant,
                vec![ContentBlock::Text(text.into())],
            )),
            input_tokens: usage,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn rows(history: &History) -> Vec<prompts::Model> {
        futures::executor::block_on(history.page(None, 100)).expect("the rows")
    }

    /// A row that was counted while `writing` counts once it is settled, and
    /// never twice: the same rule the document applies.
    #[test]
    fn a_settled_row_is_counted_once() {
        let writing = record(crate::doc::State::Writing, "half", Some(7));
        let history = History::from_records("alice", std::slice::from_ref(&writing))
            .expect("a history of rows");
        assert_eq!(
            futures::executor::block_on(history.spent()).input_tokens,
            None,
            "a row still being written has not been spent"
        );

        let mut settled = writing;
        settled.state = crate::doc::State::Done;
        futures::executor::block_on(history.rewrite(settled)).expect("the row settles");

        assert_eq!(
            futures::executor::block_on(history.spent()).input_tokens,
            Some(7)
        );
        assert_eq!(
            rows(&history)[0].state,
            crate::doc::State::Done,
            "the row was written over, not added beside"
        );
    }

    /// A stream appends to the block the row it writes already holds, rather
    /// than opening a second one: what a resumed stream depends on.
    #[test]
    fn a_stream_appends_to_the_block_of_the_row_it_is_writing() {
        let history =
            History::from_records("alice", &[record(crate::doc::State::Writing, "one", None)])
                .expect("a history of rows");

        futures::executor::block_on(history.draft_apply(&PromptDelta::Text(" two".into())))
            .expect("the stream lands");

        let prompt::Prompt::Provider(prompt) = &rows(&history)[0].prompt else {
            panic!("the row is a provider prompt");
        };
        assert_eq!(
            prompt.content,
            vec![ContentBlock::Text("one two".into())],
            "the token went on in the block it was in"
        );
    }

    /// What a settled row never does: take a token. A stream that outlived its
    /// call must not grow a row the run already ended.
    #[test]
    fn a_settled_row_takes_no_output() {
        let history = History::from_records(
            "alice",
            &[
                record(crate::doc::State::Done, "answered", None),
                record(crate::doc::State::Writing, "running", None),
            ],
        )
        .expect("a history of rows");

        // The running row is the one a stream writes, so the settled one above
        // it is left alone.
        futures::executor::block_on(history.draft_apply(&PromptDelta::Text(" more".into())))
            .expect("the stream lands");

        let written = rows(&history);
        assert_eq!(
            written[0].prompt,
            record(crate::doc::State::Done, "answered", None).prompt,
            "the settled row did not grow"
        );
    }

    /// A page names its cursor by record id: one that names no row is refused
    /// as an unknown record, not as a corrupt list, so a caller that walked a
    /// history it no longer holds learns the same thing from either backend.
    #[test]
    fn a_page_names_a_cursor_that_is_a_record() {
        let kept = record(crate::doc::State::Done, "one", None);
        let history =
            History::from_records("alice", std::slice::from_ref(&kept)).expect("a history");
        assert_eq!(rows(&history).len(), 1);

        let refused = futures::executor::block_on(history.page(Some(Uuid::now_v7()), 10));
        assert!(
            matches!(
                refused,
                Err(RideError::UnknownRecord { ref agent_id, .. }) if agent_id == "alice"
            ),
            "a cursor naming no record is an unknown record, got {refused:?}"
        );
    }
}
