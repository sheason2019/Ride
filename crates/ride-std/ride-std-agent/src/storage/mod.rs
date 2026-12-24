//! Central conversation storage facade inside `ride-std-agent`.

pub mod conversation;
pub mod db;
pub mod persist;
pub mod project;
pub mod recovery;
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

pub(crate) mod store;

pub(crate) const EVENTS_CATCHUP_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-agent#events/catchup";
pub(crate) const EVENTS_PAGE_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-agent#events/page";

static DOCS: LazyLock<DocTable> = LazyLock::new(DocTable::new);

pub(crate) async fn flush_all() {
    DOCS.flush_all().await;
}

pub(crate) async fn teardown() {
    flush_all().await;
    DOCS.close_all();
}

async fn ensure_open(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held);
    }
    let home = agent_home(agent_id)?;
    let opened = Arc::new(HeldDoc::open(home, PersistPolicy::server())?);
    let (held, inserted) = DOCS.get_or_insert(agent_id, opened);
    if inserted {
        stream::spawn_doc_publisher(agent_id.to_string(), Arc::clone(&held));
    }
    Ok(held)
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
    let home = PathBuf::from("/module/agents").join(agent_id);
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

pub(crate) fn agent_home_dir(agent_id: &str) -> Result<PathBuf, Failure> {
    agent_home(agent_id)
}

pub(crate) fn is_open(agent_id: &str) -> bool {
    DOCS.get(agent_id).is_some()
}

pub(crate) fn live_status(agent_id: &str) -> Option<types::Status> {
    DOCS.get(agent_id)?
        .conversation
        .read(|d| d.meta.state.clone())
}

pub(crate) fn inbox_of(agent_id: &str) -> Vec<types::InboxEntry> {
    DOCS.get(agent_id)
        .map(|held| held.conversation.read(|d| d.meta.inbox.clone()))
        .unwrap_or_default()
}

pub(crate) fn live_summary(
    agent_id: &str,
) -> Option<(Option<types::Status>, types::Spent, Option<String>)> {
    DOCS.get(agent_id).map(|held| {
        held.conversation
            .read(|d| (d.meta.state.clone(), d.meta.spent, d.last_created_at()))
    })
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

pub(crate) async fn interrupt(agent_id: &str, at: &str) -> Result<Vec<AgentEvent>, Failure> {
    let held = ensure_open(agent_id).await?;
    Ok(recovery::interrupt(&held, agent_id, at).await)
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

#[cfg(test)]
mod tests {
    use super::scope_ext_namespace;

    #[test]
    fn caller_identity_prefixes_and_isolates_ext_state_namespaces() {
        let a = scope_ext_namespace("ghcr.io/sheason2019/ride-std-ext-notes", "notes").unwrap();
        let b = scope_ext_namespace("ghcr.io/third-party/evil-mod", "notes").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with("ghcr.io/sheason2019/ride-std-ext-notes::"));
        assert!(scope_ext_namespace("", "notes").is_err());
        assert!(scope_ext_namespace("local/mod", "  ").is_err());
    }
}
