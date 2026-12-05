//! The daemon side: open conversations, event projection, snapshot
//! persistence, extension state, recovery, and peer `agent-events` sessions.

pub(crate) mod sessions;
mod stream;

use crate::channels::{AgentEvent, AgentSummary, ExtStateRequest, ServerReply, ServerRequest};
use crate::persist::PersistPolicy;
use crate::recovery;
use crate::store::{DocTable, HeldDoc};
use crate::wire::Failure;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

static DOCS: LazyLock<DocTable> = LazyLock::new(DocTable::new);

pub(crate) async fn flush_all() {
    DOCS.flush_all().await;
}

async fn ensure_open(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held);
    }
    let home = agent_home(agent_id)?;
    let opened = Arc::new(HeldDoc::open(home, PersistPolicy::server())?);
    Ok(DOCS.get_or_insert(agent_id, opened))
}

/// Projects one domain event onto the daemon-side conversation, auto-opening
/// on demand and immediately flushing boundary (non-streaming) events.
pub(crate) async fn project(event: AgentEvent) -> Result<(), String> {
    if matches!(event, AgentEvent::TurnDetached(_)) {
        return Ok(());
    }
    if let AgentEvent::AgentDeleted(agent_id) = event {
        DOCS.remove(&agent_id);
        sessions::drop_agent(&agent_id);
        return Ok(());
    }
    if matches!(event, AgentEvent::ToolOutput(_)) {
        if let Some(held) = DOCS.get(event.agent_id()) {
            held.project(event);
        }
        return Ok(());
    }
    let streaming = matches!(
        event,
        AgentEvent::DraftDelta(_) | AgentEvent::ThinkingMarked(_)
    );
    let held = ensure_open(event.agent_id())
        .await
        .map_err(|err| err.message)?;
    held.project(event);
    if !streaming {
        held.flush().await;
    }
    Ok(())
}

/// The workspace, agent, or subagents request, answered.
pub(crate) async fn handle(request: ServerRequest) -> Result<ServerReply, Failure> {
    match request {
        ServerRequest::PendingRecovery => Ok(ServerReply {
            agent_ids: Some(recovery::pending_recovery_agents()),
            ..Default::default()
        }),
        ServerRequest::Bootstrap(req) => {
            let held = ensure_open(&req.agent_id).await?;
            let reply =
                recovery::bootstrap(&held, &req.agent_id, req.now_secs, &req.at, req.read_only)
                    .await;
            Ok(ServerReply {
                bootstrap: Some(reply),
                ..Default::default()
            })
        }
        ServerRequest::Interrupt(req) => {
            let held = ensure_open(&req.agent_id).await?;
            recovery::interrupt(&held, &req.agent_id, &req.at).await;
            Ok(ServerReply::default())
        }
        ServerRequest::Context(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            Ok(ServerReply {
                context: Some(held.conversation.read(|d| d.context_messages())),
                ..Default::default()
            })
        }
        ServerRequest::LastAnswer(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            Ok(ServerReply {
                text: held.conversation.read(|d| d.last_answer()),
                ..Default::default()
            })
        }
        ServerRequest::Summary(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            let summary = held.conversation.read(|d| AgentSummary {
                spent: d.spent,
                last_active_at: d.last_created_at(),
                status: d.state.clone(),
            });
            Ok(ServerReply {
                summary: Some(summary),
                ..Default::default()
            })
        }
        ServerRequest::Page(req) => Ok(ServerReply {
            records: Some(
                ensure_open(&req.agent_id)
                    .await?
                    .conversation
                    .read(|d| d.page(req.before.as_deref(), req.limit))
                    .map_err(|err| Failure::new("unknown_record", err))?,
            ),
            ..Default::default()
        }),
        ServerRequest::RecordById(req) => Ok(ServerReply {
            entry: ensure_open(&req.agent_id)
                .await?
                .conversation
                .read(|d| d.record_by_id(&req.id)),
            ..Default::default()
        }),
        ServerRequest::Search(req) => Ok(ServerReply {
            records: Some(
                ensure_open(&req.agent_id)
                    .await?
                    .conversation
                    .read(|d| d.search(&req.query, req.limit)),
            ),
            ..Default::default()
        }),
        ServerRequest::SnapshotFile(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            let path = held.write_snapshot_now().await?;
            Ok(ServerReply {
                path: Some(path.display().to_string()),
                ..Default::default()
            })
        }
        ServerRequest::ImportSnapshot(req) => {
            let home = agent_home(&req.agent_id)?;
            crate::persist::import_snapshot(&home, std::path::Path::new(&req.path))
                .map_err(|err| Failure::new("corrupt", err))?;
            Ok(ServerReply::default())
        }
    }
}

pub(crate) async fn ext_state(request: ExtStateRequest) -> Result<Option<String>, Failure> {
    match request {
        ExtStateRequest::Get(key) => {
            let held = ensure_open(&key.agent_id).await?;
            Ok(held
                .conversation
                .read(|d| d.extensions.get(&key.namespace).map(|v| v.to_string())))
        }
        ExtStateRequest::Set(write) => {
            let value: serde_json::Value = serde_json::from_str(&write.value_json)
                .map_err(|err| Failure::new("invalid_request", err.to_string()))?;
            let held = ensure_open(&write.agent_id).await?;
            held.mutate_dirty(|data| {
                if value.is_null() {
                    data.extensions.remove(&write.namespace);
                } else {
                    data.extensions.insert(write.namespace, value);
                }
            });
            held.flush().await;
            Ok(None)
        }
        ExtStateRequest::Delete(key) => {
            let held = ensure_open(&key.agent_id).await?;
            held.mutate_dirty(|data| data.extensions.remove(&key.namespace));
            held.flush().await;
            Ok(None)
        }
    }
}

fn plain(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

pub(crate) fn agent_home(agent_id: &str) -> Result<PathBuf, Failure> {
    if !plain(agent_id) {
        return Err(Failure::new(
            "unknown_agent",
            format!("agent `{agent_id}` is unknown"),
        ));
    }
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held.home.clone());
    }
    let home = PathBuf::from("/bundle/agents").join(agent_id);
    if home.join("agent.json").exists() || home.join("conversation/snapshot.json").exists() {
        Ok(home)
    } else {
        Err(Failure::new(
            "unknown_agent",
            format!("agent `{agent_id}` is unknown"),
        ))
    }
}

pub(crate) async fn open_agent_events(agent_id: &str, peer: &str, query: String) {
    match ensure_open(agent_id).await {
        Ok(held) => sessions::open(agent_id, peer, held, query),
        Err(failure) => {
            if let Ok(text) = serde_json::to_string(&crate::wire::SyncFrame::Error { failure }) {
                let _ = crate::network::emit(crate::channels::AGENT_EVENTS, Some(peer), text).await;
            }
        }
    }
}

pub(crate) async fn goodbye_peer(peer: &str) {
    stream::goodbye(peer).await;
}
