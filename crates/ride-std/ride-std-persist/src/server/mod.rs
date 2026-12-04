//! The daemon side: every opened conversation, its writer, the stream that
//! keeps a client's copy one, and what the workspace above it asks.
//!
//! The workspace never holds a document. It appends a record, settles one,
//! writes a state; this module writes them into the one Loro document, keeps
//! that document on disk as a snapshot, and tells the far end what moved over
//! the socket it opened. What a client wrote the document sees as an import,
//! and an import is the one thing this side tells the workspace about without
//! being asked — a stop or a compaction a screen decided.

pub(crate) mod registry;
pub(crate) mod sessions;
mod stream;

use crate::channels::{AgentEvent, ExtStateRequest, ServerRead, ServerReply, ServerRequest};
use crate::wire::Failure;
use std::path::PathBuf;

pub(crate) use registry::{flush_all, open, opened, remove};

/// Projects one domain event onto the daemon-side Loro document.
pub(crate) fn project(event: AgentEvent) -> Result<(), String> {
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
        AgentEvent::InboxQueued { entry, .. } => conversation.inbox_append(&entry),
        AgentEvent::InboxRemoved { id, .. } => conversation.inbox_remove(&id).map(|_| ()),
        AgentEvent::RecoveryReset { .. } => conversation.reset_recovery_attempts(),
    }
}

/// The workspace's request, answered.
pub(crate) async fn handle(request: ServerRequest) -> Result<ServerReply, Failure> {
    match request {
        ServerRequest::Open(req) => {
            open(&req.agent_id, &req.home, req.clear_writing).await?;
            Ok(ServerReply::default())
        }
        ServerRequest::Close { agent_id } => {
            if let Some(held) = registry::get(&agent_id) {
                held.persister.persisted().await;
            }
            remove(&agent_id);
            sessions::drop_agent(&agent_id);
            Ok(ServerReply::default())
        }
        ServerRequest::Flush { agent_id } => {
            opened(&agent_id)?.persister.persisted().await;
            Ok(ServerReply::default())
        }
        ServerRequest::NeedsRecovery { home } => Ok(ServerReply {
            accepted: Some(crate::persist::needs_recovery_on_disk(
                std::path::Path::new(&home),
            )),
            ..Default::default()
        }),
        ServerRequest::RecordRecovery { agent_id, now_secs } => Ok(ServerReply {
            accepted: Some(
                opened(&agent_id)?
                    .conversation
                    .record_recovery_attempt(now_secs)
                    .map_err(|err| Failure::new("corrupt", err))?,
            ),
            ..Default::default()
        }),
        ServerRequest::Read(read) => read_one(read).await,
        ServerRequest::SnapshotFile { agent_id } => {
            let held = ensure_open(&agent_id).await?;
            // Nothing dirty means the debounced writer has nothing to do, and
            // a conversation nobody wrote yet has no file at all: the export
            // below is what makes the answer exist, compacted, whatever the
            // writer owed.
            held.persister.persisted().await;
            let dir = crate::persist::conversation_dir(&held.home);
            crate::persist::write_snapshot_sync(&held.conversation.document(), &dir, true)
                .map_err(|err| Failure::new("io", format!("{}: {err}", dir.display())))?;
            Ok(ServerReply {
                path: Some(dir.join(crate::persist::SNAPSHOT).display().to_string()),
                ..Default::default()
            })
        }
        ServerRequest::ImportSnapshot { home, path } => {
            // Nothing has to be open: a bundle's conversation arrives before
            // any turn did, and a copy already open here is told to read it
            // again on its next ask.
            crate::persist::import_snapshot(
                std::path::Path::new(&home),
                std::path::Path::new(&path),
            )
            .map_err(|err| Failure::new("corrupt", err))?;
            Ok(ServerReply::default())
        }
    }
}

async fn read_one(read: ServerRead) -> Result<ServerReply, Failure> {
    Ok(match read {
        ServerRead::Context { agent_id } => ServerReply {
            records: Some(opened(&agent_id)?.conversation.context_entries()),
            ..Default::default()
        },
        ServerRead::Page {
            agent_id,
            before,
            limit,
        } => ServerReply {
            records: Some(
                ensure_open(&agent_id)
                    .await?
                    .conversation
                    .page(before, limit)
                    .map_err(|err| Failure::new("unknown_record", err))?,
            ),
            ..Default::default()
        },
        ServerRead::RecordById { agent_id, id } => ServerReply {
            record: ensure_open(&agent_id).await?.conversation.record_by_id(id),
            ..Default::default()
        },
        ServerRead::Search {
            agent_id,
            query,
            limit,
        } => {
            let held = ensure_open(&agent_id).await?;
            let needle = query.to_lowercase();
            let mut hits = Vec::new();
            for at in 0..held.conversation.row_count() {
                let Some(record) = held.conversation.record_at(at) else {
                    continue;
                };
                if serde_json::to_string(&record)
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&needle)
                {
                    hits.push(record);
                    if hits.len() >= limit as usize {
                        break;
                    }
                }
            }
            ServerReply {
                records: Some(hits),
                ..Default::default()
            }
        }
        ServerRead::RecordAt { agent_id, at } => ServerReply {
            record: opened(&agent_id)?.conversation.record_at(at),
            ..Default::default()
        },
        ServerRead::RowCount { agent_id } => ServerReply {
            count: Some(opened(&agent_id)?.conversation.row_count()),
            ..Default::default()
        },
        ServerRead::LastCreatedAt { agent_id } => ServerReply {
            at: opened(&agent_id)?.conversation.last_created_at(),
            ..Default::default()
        },
        ServerRead::Spent { agent_id } => ServerReply {
            spent: Some(opened(&agent_id)?.conversation.spent()),
            ..Default::default()
        },
        ServerRead::State { agent_id } => ServerReply {
            status: opened(&agent_id)?.conversation.state(),
            ..Default::default()
        },
        ServerRead::Inbox { agent_id } => ServerReply {
            inbox: Some(opened(&agent_id)?.conversation.inbox()),
            ..Default::default()
        },
    })
}

pub(crate) async fn read_history_page(
    agent_id: &str,
    before: Option<uuid::Uuid>,
    limit: u32,
) -> Result<Vec<crate::types::Record>, Failure> {
    ensure_open(agent_id)
        .await?
        .conversation
        .page(before, limit)
        .map_err(|err| Failure::new("unknown_record", err))
}

#[derive(serde::Serialize)]
pub(crate) struct AuditEntry<'a> {
    pub id: uuid::Uuid,
    pub at: chrono::DateTime<chrono::Utc>,
    pub body: &'a crate::types::Prompt,
    pub usage: Option<crate::ride::std_provider::types::Usage>,
    pub state: crate::types::State,
    pub thinking_started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub thinking_ended_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Converts a stored conversation record into the `Entry` wire shape expected by
/// extensions calling `ReadHistoryPage` (`id`, `at`, `body`, grouped `usage`).
pub(crate) fn audit_entry(record: &crate::types::Record) -> AuditEntry<'_> {
    AuditEntry {
        id: record.id,
        at: record.created_at,
        body: &record.prompt,
        usage: record.usage(),
        state: record.state,
        thinking_started_at: record.thinking_started_at,
        thinking_ended_at: record.thinking_ended_at,
    }
}

pub(crate) async fn ext_state(request: ExtStateRequest) -> Result<Option<String>, Failure> {
    let corrupt = |err: String| Failure::new("corrupt", err);
    match request {
        ExtStateRequest::Get {
            agent_id,
            namespace,
        } => {
            let held = ensure_open(&agent_id).await?;
            Ok(held
                .conversation
                .ext_get(&namespace)
                .map(|value| value.to_string()))
        }
        ExtStateRequest::Set {
            agent_id,
            namespace,
            value_json,
        } => {
            let value: serde_json::Value = serde_json::from_str(&value_json)
                .map_err(|err| Failure::new("invalid_request", err.to_string()))?;
            let held = ensure_open(&agent_id).await?;
            if value.is_null() {
                held.conversation.ext_delete(&namespace).map_err(corrupt)?;
            } else {
                held.conversation
                    .ext_set(&namespace, &value)
                    .map_err(corrupt)?;
            }
            held.persister.persisted().await;
            Ok(None)
        }
        ExtStateRequest::Delete {
            agent_id,
            namespace,
        } => {
            let held = ensure_open(&agent_id).await?;
            held.conversation.ext_delete(&namespace).map_err(corrupt)?;
            held.persister.persisted().await;
            Ok(None)
        }
    }
}

/// `agent_id`'s conversation as this instance holds it, opened as a reader when
/// nobody has: the workspace asks about agents nobody has running, and a
/// reader's open never touches a run left writing.
async fn ensure_open(agent_id: &str) -> Result<std::sync::Arc<registry::Opened>, Failure> {
    if let Some(held) = registry::get(agent_id) {
        return Ok(held);
    }
    let home = home_of(agent_id).await?;
    open(agent_id, &home.display().to_string(), false).await
}

/// Where `agent_id`'s files live, asked of the workspace when this instance has
/// not opened it: a stream can name an agent nobody has opened.
pub(crate) async fn home_of(agent_id: &str) -> Result<PathBuf, Failure> {
    if let Some(held) = registry::get(agent_id) {
        return Ok(held.home.clone());
    }
    let ask = crate::channels::HomeRequest {
        agent_id: agent_id.to_string(),
    };
    let frame =
        serde_json::to_vec(&ask).map_err(|err| Failure::new("internal", err.to_string()))?;
    let answer = crate::network::call(crate::channels::HOME_CHANNEL, &frame)
        .await
        .map_err(|err| Failure::new("internal", err))?;
    let reply: crate::channels::HomeReply = answer
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .ok_or_else(|| Failure::new("unknown_agent", format!("agent `{agent_id}` is unknown")))?;
    reply
        .home
        .map(PathBuf::from)
        .ok_or_else(|| Failure::new("unknown_agent", format!("agent `{agent_id}` has no home")))
}

/// The `agent-events` stream a client holds: the conversation it names, caught
/// up from the version it holds, then kept current frame by frame.
pub(crate) async fn agent_events(
    agent_id: String,
    query: String,
    inbound: tokio::sync::mpsc::UnboundedReceiver<String>,
) -> Result<impl futures::Stream<Item = String> + Send + 'static, Failure> {
    let home = home_of(&agent_id).await?;
    let held = open(&agent_id, &home.display().to_string(), false).await?;
    Ok(stream::frames(held, query, inbound))
}

/// Every stream of `agent_id` this instance serves hears the goodbye, so its
/// reader reopens on the successor that serves the conversation.
pub(crate) async fn goodbye_peer(peer: &str) {
    stream::goodbye(peer).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt, Role};
    use crate::types::{Prompt, Record, State};

    #[test]
    fn audit_entry_matches_workspace_entry_wire_shape() {
        let record = Record {
            id: uuid::Uuid::from_u128(1),
            parent_id: Some(uuid::Uuid::from_u128(0)),
            created_at: chrono::Utc::now(),
            prompt: Prompt::Provider(CorePrompt::new(
                Role::User,
                vec![ContentBlock::Text("hello".into())],
            )),
            input_tokens: Some(7),
            output_tokens: Some(3),
            cache_read_tokens: None,
            cache_write_tokens: Some(1),
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        let value = serde_json::to_value(audit_entry(&record)).expect("entry serializes");
        assert_eq!(value["body"]["kind"], "provider");
        assert_eq!(value["usage"]["input_tokens"], 7);
        assert_eq!(value["usage"]["cache_write_tokens"], 1);
        assert!(value.get("parent_id").is_none());
        assert!(value.get("prompt").is_none());
        assert!(value.get("created_at").is_none());
    }
}
