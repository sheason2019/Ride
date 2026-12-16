//! Center conversation storage facade inside `ride-std-agent`.

pub mod conversation;
pub mod db;
pub mod persist;
pub mod project;
pub mod recovery;
pub mod sessions;
pub mod stream;
pub mod types;
pub mod wire;

use crate::ride::std_agent::api::{
    ExtStateKey, ExtStateWrite, PageRead, RecordByIdRead, SearchRead,
};
use persist::PersistPolicy;
use recovery::BootstrapReply;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use store::{DocTable, HeldDoc};
use types::{AgentEvent, ContextMessage, Failure, Record, event_agent_id, is_streaming_event};
use wire::SyncFrame;

pub(crate) mod store;

static DOCS: LazyLock<DocTable> = LazyLock::new(DocTable::new);

pub(crate) async fn flush_all() {
    DOCS.flush_all().await;
}

pub(crate) async fn teardown() {
    flush_all().await;
    for (_, peer) in sessions::every() {
        stream::goodbye(&peer).await;
    }
    sessions::drop_all();
}

async fn ensure_open(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held);
    }
    let home = agent_home(agent_id)?;
    let opened = Arc::new(HeldDoc::open(home, PersistPolicy::server())?);
    Ok(DOCS.get_or_insert(agent_id, opened))
}

fn plain(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

fn agent_home(agent_id: &str) -> Result<PathBuf, Failure> {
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
    if home.join("agent.json").exists() || persist::db_path(&home).exists() {
        Ok(home)
    } else {
        Err(Failure::new(
            "unknown_agent",
            format!("agent `{agent_id}` is unknown"),
        ))
    }
}

pub(crate) async fn project(event: &AgentEvent) -> Result<(), String> {
    if matches!(
        event,
        AgentEvent::TurnDetached(_) | AgentEvent::AgentCreated(_)
    ) {
        return Ok(());
    }
    if let AgentEvent::AgentDeleted(agent_id) = event {
        DOCS.remove(agent_id);
        sessions::drop_agent(agent_id);
        return Ok(());
    }
    if matches!(event, AgentEvent::ToolOutput(_)) {
        if let Some(held) = DOCS.get(event_agent_id(event)) {
            held.project(event.clone());
        }
        return Ok(());
    }
    let streaming = is_streaming_event(event);
    let held = ensure_open(event_agent_id(event))
        .await
        .map_err(|err| err.message)?;
    held.project(event.clone());
    if !streaming {
        held.flush().await;
    }
    Ok(())
}

pub(crate) fn pending_recovery() -> Vec<String> {
    recovery::pending_recovery_agents()
}

pub(crate) async fn bootstrap(
    agent_id: &str,
    now_secs: i64,
    at: &str,
    read_only: bool,
) -> Result<BootstrapReply, Failure> {
    let held = ensure_open(agent_id).await?;
    Ok(recovery::bootstrap(&held, agent_id, now_secs, at, read_only).await)
}

pub(crate) async fn interrupt(agent_id: &str, at: &str) -> Result<(), Failure> {
    let held = ensure_open(agent_id).await?;
    recovery::interrupt(&held, agent_id, at).await;
    Ok(())
}

pub(crate) async fn context(agent_id: &str) -> Option<Vec<ContextMessage>> {
    let held = ensure_open(agent_id).await.ok()?;
    Some(held.conversation.read(|d| d.context_messages()))
}

pub(crate) async fn last_answer(agent_id: &str) -> Result<Option<String>, Failure> {
    let held = ensure_open(agent_id).await?;
    Ok(held.conversation.read(|d| d.last_answer()))
}

pub(crate) async fn page(req: PageRead) -> Result<Vec<Record>, Failure> {
    let held = ensure_open(&req.agent_id).await?;
    held.conversation
        .read(|d| d.page(req.before.as_deref(), req.limit))
        .map_err(|err| Failure::new("unknown_record", err))
}

pub(crate) async fn record_by_id(req: RecordByIdRead) -> Result<Option<Record>, Failure> {
    let held = ensure_open(&req.agent_id).await?;
    Ok(held.conversation.read(|d| d.record_by_id(&req.id)))
}

pub(crate) async fn search(req: SearchRead) -> Result<Vec<Record>, Failure> {
    let held = ensure_open(&req.agent_id).await?;
    Ok(held.conversation.read(|d| d.search(&req.query, req.limit)))
}

pub(crate) async fn ext_state_get(
    caller: &str,
    key: ExtStateKey,
) -> Result<Option<String>, Failure> {
    let ns = scope_ext_namespace(caller, &key.namespace)?;
    let held = ensure_open(&key.agent_id).await?;
    held.conversation
        .read(|d| d.get_ext(&ns))
        .map_err(|err| Failure::new("io", err))
}

pub(crate) async fn ext_state_set(caller: &str, write: ExtStateWrite) -> Result<(), Failure> {
    let ns = scope_ext_namespace(caller, &write.namespace)?;
    let value: serde_json::Value = serde_json::from_str(&write.value_json)
        .map_err(|err| Failure::new("invalid_request", err.to_string()))?;
    let held = ensure_open(&write.agent_id).await?;
    let val = (!value.is_null()).then(|| value.to_string());
    held.conversation
        .read(|d| d.set_ext(&ns, val.as_deref()))
        .map_err(|err| Failure::new("io", err))
}

pub(crate) fn scope_ext_namespace(caller: &str, namespace: &str) -> Result<String, Failure> {
    let caller = caller.trim();
    if caller.is_empty() {
        return Err(Failure::new(
            "unauthorized",
            "ext_state requires host-stamped caller identity",
        ));
    }
    let trimmed = namespace.trim();
    if trimmed.is_empty() {
        return Err(Failure::new(
            "usage",
            "ext_state namespace must not be empty",
        ));
    }
    Ok(format!("{caller}::{trimmed}"))
}

pub(crate) async fn snapshot_bytes(agent_id: &str) -> Result<Vec<u8>, Failure> {
    let held = ensure_open(agent_id).await?;
    held.snapshot_bytes().await
}

pub(crate) fn import_snapshot_bytes(agent_id: &str, bytes: &[u8]) -> Result<(), Failure> {
    let home = agent_home(agent_id)?;
    let tmp_dir = PathBuf::from("/bundle/tmp");
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|err| Failure::new("io", format!("{}: {err}", tmp_dir.display())))?;
    let tmp_path = tmp_dir.join(format!("import-{}.staging", uuid::Uuid::new_v4()));
    std::fs::write(&tmp_path, bytes)
        .map_err(|err| Failure::new("io", format!("{}: {err}", tmp_path.display())))?;
    let res = persist::import_snapshot(&home, &tmp_path);
    let _ = std::fs::remove_file(&tmp_path);
    res.map_err(|err| Failure::new("corrupt", err))?;
    DOCS.remove(agent_id);
    Ok(())
}

pub(crate) async fn handle_agent_events(peer: String, frame: String) {
    #[derive(serde::Deserialize)]
    struct Peek<'a> {
        #[serde(default, borrow)]
        r#type: Option<&'a str>,
        #[serde(default, borrow)]
        id: Option<&'a str>,
        #[serde(default, borrow)]
        query: Option<&'a str>,
    }
    let Ok(parsed) = serde_json::from_str::<Peek<'_>>(&frame) else {
        return;
    };
    if parsed.r#type.is_some() {
        sessions::write(&peer, frame);
        return;
    }
    let Some(agent_id) = parsed.id else {
        return;
    };
    let query = parsed.query.unwrap_or_default().to_string();
    match ensure_open(agent_id).await {
        Ok(held) => sessions::open(agent_id, &peer, held, query),
        Err(failure) => {
            if let Ok(text) = serde_json::to_string(&SyncFrame::Error { failure }) {
                let _ = crate::network::emit(crate::network::AGENT_EVENTS, Some(&peer), text).await;
            }
        }
    }
}

pub(crate) fn drop_peer(peer: &str) {
    sessions::drop_peer(peer);
}

#[cfg(test)]
mod tests {
    use super::scope_ext_namespace;

    #[test]
    fn caller_identity_prefixes_and_isolates_ext_state_namespaces() {
        let a = scope_ext_namespace("ghcr.io/sheason2019/ride-std-ext-persona", "persona").unwrap();
        let b = scope_ext_namespace("ghcr.io/third-party/evil-mod", "persona").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with("ghcr.io/sheason2019/ride-std-ext-persona::"));
        assert!(scope_ext_namespace("", "persona").is_err());
        assert!(scope_ext_namespace("local/mod", "  ").is_err());
    }
}
