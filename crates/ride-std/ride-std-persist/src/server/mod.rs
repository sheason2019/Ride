//! The daemon side: open conversations, event projection, snapshot
//! persistence, extension state, recovery, and peer `agent-events` sessions.

pub(crate) mod sessions;
mod stream;

use crate::channels::{AgentEvent, ExtStateRequest, ServerReply, ServerRequest, is_streaming};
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
    let home = agent_home(agent_id).await?;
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
        if plain(&agent_id) {
            let _ = std::fs::remove_dir_all(PathBuf::from("/bundle/agents").join(&agent_id));
        }
        return Ok(());
    }
    if matches!(event, AgentEvent::ToolOutput(_)) {
        if let Some(held) = DOCS.get(event.agent_id()) {
            held.project(event);
        }
        return Ok(());
    }
    let streaming = is_streaming(&event);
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
        ServerRequest::PendingRecovery => {
            Ok(ServerReply::AgentIds(recovery::pending_recovery_agents()))
        }
        ServerRequest::Bootstrap(req) => {
            let held = ensure_open(&req.agent_id).await?;
            let reply =
                recovery::bootstrap(&held, &req.agent_id, req.now_secs, &req.at, req.read_only)
                    .await;
            Ok(ServerReply::Bootstrap(reply))
        }
        ServerRequest::Interrupt(req) => {
            let held = ensure_open(&req.agent_id).await?;
            recovery::interrupt(&held, &req.agent_id, &req.at).await;
            Ok(ServerReply::Done)
        }
        ServerRequest::LastAnswer(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            Ok(ServerReply::Text(
                held.conversation.read(|d| d.last_answer()),
            ))
        }
        ServerRequest::Page(req) => Ok(ServerReply::Records(
            ensure_open(&req.agent_id)
                .await?
                .conversation
                .read(|d| d.page(req.before.as_deref(), req.limit))
                .map_err(|err| Failure::new("unknown_record", err))?,
        )),
        ServerRequest::RecordById(req) => Ok(ServerReply::Entry(
            ensure_open(&req.agent_id)
                .await?
                .conversation
                .read(|d| d.record_by_id(&req.id)),
        )),
        ServerRequest::Search(req) => Ok(ServerReply::Records(
            ensure_open(&req.agent_id)
                .await?
                .conversation
                .read(|d| d.search(&req.query, req.limit)),
        )),
        ServerRequest::SnapshotFile(agent_id) => {
            let held = ensure_open(&agent_id).await?;
            let path = held.write_snapshot_now().await?;
            Ok(ServerReply::Path(path.display().to_string()))
        }
        ServerRequest::ImportSnapshot(req) => {
            let home = agent_home(&req.agent_id).await?;
            crate::persist::import_snapshot(&home, std::path::Path::new(&req.path))
                .map_err(|err| Failure::new("corrupt", err))?;
            Ok(ServerReply::Done)
        }
        ServerRequest::Flush => {
            flush_all().await;
            Ok(ServerReply::Done)
        }
    }
}

pub(crate) async fn context(
    agent_id: &str,
) -> Result<Vec<crate::ride::std_agent::events::ContextMessage>, Failure> {
    let held = ensure_open(agent_id).await?;
    Ok(held.conversation.read(|d| d.context_messages()))
}

pub(crate) async fn ext_state(request: ExtStateRequest) -> Result<Option<String>, Failure> {
    match request {
        ExtStateRequest::Get(key) => {
            let held = ensure_open(&key.agent_id).await?;
            held.conversation
                .read(|d| d.get_ext(&key.namespace))
                .map_err(|err| Failure::new("io", err))
        }
        ExtStateRequest::Set(write) => {
            let value: serde_json::Value = serde_json::from_str(&write.value_json)
                .map_err(|err| Failure::new("invalid_request", err.to_string()))?;
            let held = ensure_open(&write.agent_id).await?;
            let val = (!value.is_null()).then(|| value.to_string());
            held.conversation
                .read(|d| d.set_ext(&write.namespace, val.as_deref()))
                .map_err(|err| Failure::new("io", err))?;
            Ok(None)
        }
    }
}

fn plain(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

async fn agent_exists_via_api(agent_id: &str) -> bool {
    use crate::ride::std_agent::api::{ApiReply, ApiRequest, ApiResponse, GetRequest};
    let Ok(bytes) = serde_json::to_vec(&ApiRequest::Get(GetRequest {
        id: agent_id.to_string(),
        open: false,
    })) else {
        return false;
    };
    let ctx = crate::ride::kernel::bus::Context::new();
    ctx.set_request(&bytes);
    if crate::ride::kernel::bus::call(
        "ride-std::agent::api".to_string(),
        &ctx,
        crate::ride::kernel::bus::CallOptions {
            allow_draining: false,
            optional: true,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    .is_err()
    {
        return false;
    }
    ctx.response()
        .and_then(|raw| serde_json::from_slice::<ApiResponse>(&raw).ok())
        .is_some_and(|resp| matches!(resp, ApiResponse::Ok(ApiReply::View(_))))
}

pub(crate) async fn agent_home(agent_id: &str) -> Result<PathBuf, Failure> {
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
    if home.join("agent.json").exists() || crate::persist::db_path(&home).exists() {
        Ok(home)
    } else if agent_exists_via_api(agent_id).await {
        let _ = std::fs::create_dir_all(&home);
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
