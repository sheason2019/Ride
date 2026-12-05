//! The daemon side: open conversations, event projection, snapshot
//! persistence, extension state, and peer `agent-events` sessions.

pub(crate) mod sessions;
mod stream;

use crate::channels::{
    AgentEvent, ExtStateRequest, HomeRequest, HomeResponse, ServerRead, ServerReply, ServerRequest,
};
use crate::persist::PersistPolicy;
use crate::store::{DocTable, HeldDoc};
use crate::wire::Failure;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

static DOCS: LazyLock<DocTable> = LazyLock::new(DocTable::new);

pub(crate) async fn flush_all() {
    DOCS.flush_all().await;
}

fn opened(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    DOCS.get(agent_id)
        .ok_or_else(|| Failure::new("unopened", format!("agent `{agent_id}` is not open")))
}

async fn ensure_open(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held);
    }
    let home = home_of(agent_id).await?;
    let opened = Arc::new(HeldDoc::open(home, PersistPolicy::server())?);
    Ok(DOCS.get_or_insert(agent_id, opened))
}

/// Projects one domain event onto the daemon-side conversation.
pub(crate) fn project(event: AgentEvent) -> Result<(), String> {
    let held = opened(event.agent_id()).map_err(|err| err.message)?;
    held.project(event);
    Ok(())
}

/// The workspace's request, answered.
pub(crate) async fn handle(request: ServerRequest) -> Result<ServerReply, Failure> {
    match request {
        ServerRequest::Open(req) => {
            if DOCS.get(&req.agent_id).is_none() {
                let doc = Arc::new(HeldDoc::open(
                    PathBuf::from(&req.home),
                    PersistPolicy::server(),
                )?);
                DOCS.get_or_insert(&req.agent_id, doc);
            }
            let _ = req.clear_writing;
            Ok(ServerReply::default())
        }
        ServerRequest::Close(agent_id) => {
            if let Some(held) = DOCS.get(&agent_id) {
                held.flush().await;
            }
            DOCS.remove(&agent_id);
            sessions::drop_agent(&agent_id);
            Ok(ServerReply::default())
        }
        ServerRequest::Flush(agent_id) => {
            opened(&agent_id)?.flush().await;
            Ok(ServerReply::default())
        }
        ServerRequest::NeedsRecovery(home) => Ok(ServerReply {
            accepted: Some(crate::persist::needs_recovery_on_disk(
                std::path::Path::new(&home),
            )),
            ..Default::default()
        }),
        ServerRequest::RecordRecovery(req) => {
            let accepted = opened(&req.agent_id)?
                .mutate_dirty(|data| data.record_recovery_attempt(req.now_secs));
            Ok(ServerReply {
                accepted: Some(accepted),
                ..Default::default()
            })
        }
        ServerRequest::Read(read) => read_one(read).await,
        ServerRequest::SnapshotFile(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            let path = held.write_snapshot_now().await?;
            Ok(ServerReply {
                path: Some(path.display().to_string()),
                ..Default::default()
            })
        }
        ServerRequest::ImportSnapshot(req) => {
            crate::persist::import_snapshot(
                std::path::Path::new(&req.home),
                std::path::Path::new(&req.path),
            )
            .map_err(|err| Failure::new("corrupt", err))?;
            Ok(ServerReply::default())
        }
    }
}

async fn read_one(read: ServerRead) -> Result<ServerReply, Failure> {
    Ok(match read {
        ServerRead::Context(agent_id) => ServerReply {
            records: Some(
                opened(&agent_id)?
                    .conversation
                    .read(|d| d.context_entries()),
            ),
            ..Default::default()
        },
        ServerRead::Page(req) => ServerReply {
            records: Some(
                ensure_open(&req.agent_id)
                    .await?
                    .conversation
                    .read(|d| d.page(req.before.as_deref(), req.limit))
                    .map_err(|err| Failure::new("unknown_record", err))?,
            ),
            ..Default::default()
        },
        ServerRead::RecordById(req) => ServerReply {
            entry: ensure_open(&req.agent_id)
                .await?
                .conversation
                .read(|d| d.record_by_id(&req.id)),
            ..Default::default()
        },
        ServerRead::Search(req) => ServerReply {
            records: Some(
                ensure_open(&req.agent_id)
                    .await?
                    .conversation
                    .read(|d| d.search(&req.query, req.limit)),
            ),
            ..Default::default()
        },
        ServerRead::RecordAt(req) => ServerReply {
            entry: opened(&req.agent_id)?
                .conversation
                .read(|d| d.record_at(req.at as usize)),
            ..Default::default()
        },
        ServerRead::RowCount(agent_id) => ServerReply {
            count: Some(
                opened(&agent_id)?
                    .conversation
                    .read(|d| d.row_count() as u64),
            ),
            ..Default::default()
        },
        ServerRead::LastCreatedAt(agent_id) => ServerReply {
            at: opened(&agent_id)?
                .conversation
                .read(|d| d.last_created_at()),
            ..Default::default()
        },
        ServerRead::Spent(agent_id) => ServerReply {
            spent: Some(opened(&agent_id)?.conversation.read(|d| d.spent)),
            ..Default::default()
        },
        ServerRead::State(agent_id) => ServerReply {
            status: opened(&agent_id)?.conversation.read(|d| d.state.clone()),
            ..Default::default()
        },
        ServerRead::Inbox(agent_id) => ServerReply {
            inbox: Some(opened(&agent_id)?.conversation.read(|d| d.inbox.clone())),
            ..Default::default()
        },
    })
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

pub(crate) async fn home_of(agent_id: &str) -> Result<PathBuf, Failure> {
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held.home.clone());
    }
    let ask = HomeRequest {
        agent_id: agent_id.to_string(),
    };
    let frame =
        serde_json::to_vec(&ask).map_err(|err| Failure::new("internal", err.to_string()))?;
    let answer = crate::network::call(crate::channels::HOME_CHANNEL, &frame)
        .await
        .map_err(|err| Failure::new("internal", err))?;
    match answer.and_then(|raw| serde_json::from_slice::<HomeResponse>(&raw).ok()) {
        Some(HomeResponse::Ok(reply)) => reply.home.map(PathBuf::from).ok_or_else(|| {
            Failure::new("unknown_agent", format!("agent `{agent_id}` has no home"))
        }),
        Some(HomeResponse::Err(failure)) => Err(failure),
        None => Err(Failure::new(
            "unknown_agent",
            format!("agent `{agent_id}` is unknown"),
        )),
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
