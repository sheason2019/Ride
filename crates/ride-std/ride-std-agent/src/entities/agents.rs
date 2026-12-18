//! Agent entity registry (`agent.json`), media, inbox/recovery orchestration,
//! and live status tracking inside `ride-std-agent`.

use super::error::AgentError;
use super::live::LiveAgent;
use super::media::{self, Media};
use super::store::{AGENT, AgentRecord, AgentView, Store, new_record, record_at, unknown_agent};
use crate::model_cache::{self, RunConfig};
use crate::ride::std_agent::events::{
    AgentEvent, InboxEntry, InboxQueuedEvent, InboxRemovedEvent, Status, StatusChangedEvent,
};
use crate::ride::std_provider::types::{ContentBlock, Prompt, Role};
use crate::runtime::{self, CompactCmd, EnqueueCmd, ResumeCmd};
use crate::storage::recovery::RecoveryAction;
use crate::storage::types::status_is_busy;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tokio::sync::{Mutex, broadcast};
use uuid::Uuid;

const CHANGES: usize = 1024;
const RECOVERY_DELAY_MS: u64 = 2_000;

pub(crate) struct CreateAgent<'a> {
    pub name: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub parent_id: Option<&'a str>,
    pub media_owner: Option<&'a str>,
    pub subagent: bool,
}

pub(crate) struct Agents {
    pub(super) store: Store,
    media: Media,
    pub(super) changes: broadcast::Sender<String>,
    pub(super) live: StdMutex<HashMap<String, LiveAgent>>,
    openings: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

static REGISTRY: LazyLock<std::sync::RwLock<Option<Arc<Agents>>>> =
    LazyLock::new(|| std::sync::RwLock::new(None));

pub(crate) fn install(agents: Arc<Agents>) {
    *REGISTRY.write().unwrap_or_else(|e| e.into_inner()) = Some(agents);
}

pub(crate) fn clear() {
    *REGISTRY.write().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn get() -> Result<Arc<Agents>, AgentError> {
    REGISTRY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| AgentError::agent("unavailable", "the agent service is not open", 503))
}

impl Agents {
    pub(crate) fn new(root: PathBuf) -> Arc<Self> {
        let store = Store::new(root);
        let media = Media::new(store.clone());
        Arc::new(Self {
            store,
            media,
            changes: broadcast::channel(CHANGES).0,
            live: StdMutex::new(HashMap::new()),
            openings: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    pub(crate) fn media(&self) -> &Media {
        &self.media
    }

    pub(crate) fn changes(&self) -> &broadcast::Sender<String> {
        &self.changes
    }

    async fn one_at_a_time(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut openings = self.openings.lock().await;
            openings.entry(id.to_string()).or_default().clone()
        };
        gate.lock_owned().await
    }

    pub(crate) async fn record(&self, id: &str) -> Result<AgentRecord, AgentError> {
        let home = self.store.agent_home(id).ok_or_else(|| unknown_agent(id))?;
        record_at(&self.store, &home).await
    }

    pub(crate) async fn rows(&self) -> Result<Vec<AgentRecord>, AgentError> {
        self.store.agent_rows().await
    }

    pub(crate) async fn named(&self, name: &str) -> Result<Option<AgentRecord>, AgentError> {
        Ok(self.rows().await?.into_iter().find(|row| row.name == name))
    }

    pub(crate) async fn create(&self, ask: CreateAgent<'_>) -> Result<AgentRecord, AgentError> {
        let model = ask
            .model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .or_else(model_cache::default_model);
        let name = ask.name.trim();
        if !name.is_empty() {
            return self.insert(name, model.as_deref(), &ask).await;
        }
        for _ in 0..8 {
            let generated = format!("agent-{}", &Uuid::new_v4().simple().to_string()[..8]);
            match self.insert(&generated, model.as_deref(), &ask).await {
                Ok(record) => return Ok(record),
                Err(AgentError::Agent { code, .. }) if code == "agent_name_taken" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(AgentError::agent(
            "agent_name_taken",
            "agent name `agent` is already taken",
            409,
        ))
    }

    async fn insert(
        &self,
        name: &str,
        model: Option<&str>,
        ask: &CreateAgent<'_>,
    ) -> Result<AgentRecord, AgentError> {
        let effort = model_cache::check_model_effort(model, ask.effort)?;
        let _naming = self.store.naming().await;
        if self.named(name).await?.is_some() {
            return Err(AgentError::agent(
                "agent_name_taken",
                format!("agent name `{name}` is already taken"),
                409,
            ));
        }
        let record = new_record(
            name,
            model.map(str::to_string),
            effort.map(|e| model_cache::effort_name(e).to_string()),
            ask.parent_id.map(str::to_string),
            ask.media_owner.map(str::to_string),
            ask.subagent,
        );
        let home = self.store.agent(&record.id);
        self.store.write(&home.join(AGENT), &record).await?;
        crate::bus::emit_event(&AgentEvent::AgentCreated(record.id.clone())).await;
        let _ = self.changes.send(record.id.clone());
        Ok(record)
    }

    pub(crate) async fn update(
        &self,
        id: &str,
        change: impl FnOnce(&mut AgentRecord) -> Result<(), AgentError>,
    ) -> Result<(), AgentError> {
        let home = self.store.agent_home(id).ok_or_else(|| unknown_agent(id))?;
        self.store
            .modify(&home.join(AGENT), change)
            .await?
            .ok_or_else(|| unknown_agent(id))?;
        let _ = self.changes.send(id.to_string());
        Ok(())
    }

    pub(crate) async fn delete(&self, id: &str) -> Result<(), AgentError> {
        let home = self.store.agent_home(id).ok_or_else(|| unknown_agent(id))?;
        let _held = self.one_at_a_time(id).await;
        self.cancel_recovery(id);
        runtime::close(id);
        crate::bus::emit_event(&AgentEvent::AgentDeleted(id.to_string())).await;
        self.store.remove_dir(&home).await?;
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        let _ = self.changes.send(id.to_string());
        drop(_held);
        if let Ok(mut openings) = self.openings.try_lock() {
            openings.remove(id);
        }
        Ok(())
    }

    pub(crate) async fn delete_subtree(&self, id: &str) -> Result<Vec<String>, AgentError> {
        let rows = self.rows().await?;
        let mut by_parent: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            if let Some(parent) = row.parent_id {
                by_parent.entry(parent).or_default().push(row.id);
            }
        }
        let mut taken = Vec::new();
        let mut seen = std::collections::HashSet::from([id.to_string()]);
        let mut frontier = vec![id.to_string()];
        while let Some(parent) = frontier.pop() {
            if let Some(children) = by_parent.get(&parent) {
                for child in children {
                    if seen.insert(child.clone()) {
                        taken.push(child.clone());
                        frontier.push(child.clone());
                    }
                }
            }
        }
        taken.reverse();
        taken.push(id.to_string());
        for member in &taken {
            match self.delete(member).await {
                Err(AgentError::Agent { code, .. }) if code == "unknown_agent" => continue,
                Err(err) => return Err(err),
                Ok(()) => {}
            }
        }
        Ok(taken)
    }

    pub(crate) async fn open_agent(
        self: &Arc<Self>,
        id: &str,
        settle: bool,
    ) -> Result<(), AgentError> {
        let already_open = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|l| l.is_open);
        if already_open {
            return Ok(());
        }
        let _one = self.one_at_a_time(id).await;
        let already_open = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|l| l.is_open);
        if already_open {
            return Ok(());
        }
        let _ = self.record(id).await?;
        let boot =
            crate::storage::bootstrap(id, Utc::now().timestamp(), &crate::now_rfc3339(), !settle)
                .await
                .map_err(|f| AgentError::agent(f.code, f.message, f.status.unwrap_or(500)))?;
        let status = boot
            .status
            .filter(|s| settle || !status_is_busy(s))
            .unwrap_or(Status::Idle);
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            entry.is_open = true;
            entry.status = Some(status);
            entry.spent = boot.spent;
            entry.last_active_at = boot.last_active_at;
            entry.pending_inbox = boot.inbox;
        }
        self.schedule_recovery(id, boot.action);
        if settle {
            self.resume_inbox(id).await;
        }
        let _ = self.changes.send(id.to_string());
        Ok(())
    }

    pub(crate) async fn recover_interrupted(self: &Arc<Self>) {
        for id in crate::storage::pending_recovery() {
            if self.store.agent_home(&id).is_none() {
                continue;
            }
            if let Err(err) = self.open_agent(&id, true).await {
                eprintln!("warning: agent {id} was not recovered: {err}");
            }
        }
    }

    fn cancel_recovery(&self, id: &str) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let entry = live.entry(id.to_string()).or_default();
        entry.recovery_generation += 1;
    }

    fn schedule_recovery(self: &Arc<Self>, id: &str, action: RecoveryAction) {
        if action == RecoveryAction::None {
            return;
        }
        let generation = {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            entry.recovery_generation += 1;
            entry.recovery_generation
        };
        let agents = self.clone();
        let agent_id = id.to_string();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            crate::network::sleep(std::time::Duration::from_millis(RECOVERY_DELAY_MS)).await;
            let cancelled_or_interrupted = {
                let live = agents.live.lock().unwrap_or_else(|e| e.into_inner());
                live.get(&agent_id).is_none_or(|e| {
                    e.recovery_generation != generation || e.status == Some(Status::Interrupted)
                })
            };
            if cancelled_or_interrupted || crate::is_retiring() {
                return;
            }
            let config = match agents.resolve_run_config(&agent_id).await {
                Ok(config) => config,
                Err(err) => {
                    emit_status(&agent_id, Status::Failed(err.to_string())).await;
                    return;
                }
            };
            match action {
                RecoveryAction::ResumeAnswering => {
                    runtime::resume(ResumeCmd { agent_id, config });
                }
                RecoveryAction::ResumeCompacting => {
                    runtime::compact(CompactCmd { agent_id, config });
                }
                RecoveryAction::None => {}
            }
        }));
    }

    pub(crate) async fn recover_agent(self: &Arc<Self>, id: &str) {
        if crate::is_retiring() || self.store.agent_home(id).is_none() {
            return;
        }
        match crate::storage::bootstrap(id, Utc::now().timestamp(), &crate::now_rfc3339(), false)
            .await
        {
            Ok(boot) => {
                {
                    let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = live.entry(id.to_string()).or_default();
                    entry.is_open = true;
                    if let Some(status) = boot.status {
                        entry.status = Some(status);
                    }
                    entry.spent = boot.spent;
                    entry.last_active_at = boot.last_active_at;
                    entry.pending_inbox = boot.inbox;
                }
                self.schedule_recovery(id, boot.action);
            }
            Err(err) => {
                eprintln!("warning: agent {id} detached turn was not repaired: {err}");
            }
        }
    }

    pub(crate) async fn view(
        self: &Arc<Self>,
        id: &str,
        open: bool,
    ) -> Result<AgentView, AgentError> {
        if open {
            self.open_agent(id, false).await?;
        }
        let meta = self.record(id).await?;
        let is_open = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|l| l.is_open);
        if !is_open {
            return Ok(cold_view_of(meta));
        }
        Ok(self.open_view(meta))
    }

    pub(crate) async fn views(self: &Arc<Self>) -> Result<Vec<AgentView>, AgentError> {
        let open_ids: std::collections::HashSet<String> = {
            self.live
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|(_, l)| l.is_open)
                .map(|(id, _)| id.clone())
                .collect()
        };
        let rows = self.rows().await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            if open_ids.contains(&row.id) {
                views.push(self.open_view(row));
            } else {
                views.push(cold_view_of(row));
            }
        }
        Ok(views)
    }

    fn open_view(&self, meta: AgentRecord) -> AgentView {
        let (live_status, context, spent, seen_at) = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.get(&meta.id);
            let live_status = entry.and_then(|e| e.status.clone());
            let context = entry.and_then(|e| e.context);
            let spent = entry
                .map(LiveAgent::spent_with_writing)
                .unwrap_or(meta.cached_spent);
            let last_at = entry.and_then(|e| e.last_active_at.clone());
            (live_status, context, spent, last_at)
        };
        let status = live_status.unwrap_or(Status::Idle);
        let active_str = seen_at.or_else(|| meta.last_active_at.clone());
        let seen = active_str
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|| meta.created_at.with_timezone(&Utc));
        AgentView {
            meta,
            status,
            seen_at: seen,
            spent,
            context,
            is_open: true,
        }
    }

    pub(crate) async fn resolve_run_config(&self, id: &str) -> Result<RunConfig, AgentError> {
        let row = self.record(id).await?;
        model_cache::resolve_run_config(&row)
    }

    fn current_status(&self, id: &str) -> Status {
        self.live_status(id).unwrap_or(Status::Idle)
    }

    pub(crate) async fn post(
        self: &Arc<Self>,
        id: &str,
        content: Vec<ContentBlock>,
        extra: Map<String, Value>,
        notification: bool,
    ) -> Result<Uuid, AgentError> {
        let decoded = media::check_images(&content).map_err(|usage| AgentError::Usage { usage })?;
        self.open_agent(id, false).await?;
        let content = self.media.externalize_decoded(id, content, decoded).await;
        let content = crate::bus::prompt_ingest(id, content, notification).await;
        let item_id = Uuid::now_v7();
        let item_str = item_id.to_string();
        let entry = InboxEntry {
            id: item_str.clone(),
            role: Role::User,
            content: content.clone(),
            sent_at: Utc::now().to_rfc3339(),
            extra_json: (!extra.is_empty())
                .then(|| serde_json::to_string(&extra).ok())
                .flatten(),
            taken: None,
            notification,
        };
        crate::bus::emit_event(&AgentEvent::InboxQueued(InboxQueuedEvent {
            agent_id: id.to_string(),
            entry: entry.clone(),
        }))
        .await;
        let run_cfg = match self.resolve_run_config(id).await {
            Ok(cfg) => cfg,
            Err(AgentError::Agent { code, .. }) if code == "no_model" => {
                let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
                let l = live.entry(id.to_string()).or_default();
                if !l.pending_inbox.iter().any(|held| held.id == item_str) {
                    l.pending_inbox.push(entry);
                }
                drop(live);
                let _ = self.changes.send(id.to_string());
                return Ok(item_id);
            }
            Err(err) => {
                emit_inbox_removed(id, &item_str).await;
                return Err(err);
            }
        };
        let current = self.current_status(id);
        let wake = if !notification {
            self.cancel_recovery(id);
            if current != Status::Answering {
                emit_status(id, Status::Answering).await;
            }
            true
        } else {
            current != Status::Interrupted
        };
        if wake {
            if !notification && !status_is_busy(&current) {
                self.enqueue_pending_before(id, &item_str, &run_cfg);
            }
            let prompt = Prompt {
                role: Role::User,
                content,
                extra_json: entry.extra_json.clone(),
            };
            runtime::enqueue(EnqueueCmd {
                agent_id: id.to_string(),
                item_id: item_str,
                prompt,
                created_at: crate::now_rfc3339(),
                notification,
                config: run_cfg,
            });
        }
        let _ = self.changes.send(id.to_string());
        Ok(item_id)
    }

    fn enqueue_entries(&self, id: &str, entries: Vec<InboxEntry>, config: &RunConfig) {
        for entry in entries {
            let prompt = Prompt {
                role: Role::User,
                content: entry.content,
                extra_json: entry.extra_json,
            };
            runtime::enqueue(EnqueueCmd {
                agent_id: id.to_string(),
                item_id: entry.id,
                prompt,
                created_at: crate::now_rfc3339(),
                notification: entry.notification,
                config: config.clone(),
            });
        }
    }

    fn enqueue_pending_before(&self, id: &str, exclude_id: &str, config: &RunConfig) {
        let entries: Vec<InboxEntry> = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|l| {
                l.pending_inbox
                    .iter()
                    .filter(|e| e.id != exclude_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        self.enqueue_entries(id, entries, config);
    }

    pub(crate) async fn resume_inbox(self: &Arc<Self>, id: &str) {
        let (entries, active) = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.get(id);
            (
                entry.map(|l| l.pending_inbox.clone()).unwrap_or_default(),
                entry.and_then(|l| l.active_item.clone()),
            )
        };
        if entries.is_empty() {
            return;
        }
        let Ok(config) = self.resolve_run_config(id).await else {
            return;
        };
        let stopped = self.current_status(id) == Status::Interrupted;
        let filtered: Vec<InboxEntry> = entries
            .into_iter()
            .filter(|entry| {
                active.as_deref() != Some(entry.id.as_str()) && !(entry.notification && stopped)
            })
            .collect();
        if !filtered.is_empty() {
            self.enqueue_entries(id, filtered, &config);
            let _ = self.changes.send(id.to_string());
        }
    }

    pub(crate) async fn interrupt(self: &Arc<Self>, id: &str) -> Result<(), AgentError> {
        self.open_agent(id, false).await?;
        self.cancel_recovery(id);
        runtime::interrupt(id).await;
        let _ = crate::storage::interrupt(id, &crate::now_rfc3339()).await;
        if self.live_status(id) != Some(Status::Interrupted) {
            emit_status(id, Status::Interrupted).await;
        }
        let _ = self.changes.send(id.to_string());
        Ok(())
    }

    pub(crate) async fn compact(self: &Arc<Self>, id: &str) -> Result<(), AgentError> {
        self.open_agent(id, false).await?;
        let config = self.resolve_run_config(id).await?;
        runtime::compact(CompactCmd {
            agent_id: id.to_string(),
            config,
        });
        Ok(())
    }

    pub(crate) async fn withdraw(
        self: &Arc<Self>,
        id: &str,
        item_id: Option<&str>,
    ) -> Result<Option<InboxEntry>, AgentError> {
        self.open_agent(id, false).await?;
        let withdrawn_id = runtime::withdraw(id, item_id);
        let entry = {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            let active = entry.active_item.as_deref();
            match withdrawn_id.as_deref().or(item_id) {
                Some(target) => entry
                    .pending_inbox
                    .iter()
                    .position(|e| {
                        !e.notification && Some(e.id.as_str()) != active && e.id == target
                    })
                    .map(|pos| entry.pending_inbox.remove(pos)),
                None => entry
                    .pending_inbox
                    .iter()
                    .rposition(|e| !e.notification && Some(e.id.as_str()) != active)
                    .map(|pos| entry.pending_inbox.remove(pos)),
            }
        };
        if let Some(ref removed) = entry {
            emit_inbox_removed(id, &removed.id).await;
            let _ = self.changes.send(id.to_string());
        }
        Ok(entry)
    }

    pub(crate) async fn send_now(
        self: &Arc<Self>,
        id: &str,
        item_id: &str,
    ) -> Result<(), AgentError> {
        self.open_agent(id, false).await?;
        let exists = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.get(id).is_some_and(|l| {
                l.active_item.as_deref() != Some(item_id)
                    && l.pending_inbox.iter().any(|e| e.id == item_id)
            })
        };
        if !exists {
            return Ok(());
        }
        let config = self.resolve_run_config(id).await?;
        self.cancel_recovery(id);
        let was_busy = status_is_busy(&self.current_status(id));
        runtime::interrupt(id).await;
        if was_busy {
            let _ = crate::storage::interrupt(id, &crate::now_rfc3339()).await;
        }
        let entries = {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let l = live.entry(id.to_string()).or_default();
            if let Some(pos) = l.pending_inbox.iter().position(|e| e.id == item_id) {
                let chosen = l.pending_inbox.remove(pos);
                l.pending_inbox.insert(0, chosen);
            }
            l.pending_inbox.clone()
        };
        if !entries.is_empty() {
            emit_status(id, Status::Answering).await;
            self.enqueue_entries(id, entries, &config);
        }
        let _ = self.changes.send(id.to_string());
        Ok(())
    }
}

async fn emit_status(id: &str, status: Status) {
    crate::bus::emit_event(&AgentEvent::StatusChanged(StatusChangedEvent {
        agent_id: id.to_string(),
        status,
        inbox_id: None,
    }))
    .await;
}

async fn emit_inbox_removed(id: &str, item_id: &str) {
    crate::bus::emit_event(&AgentEvent::InboxRemoved(InboxRemovedEvent {
        agent_id: id.to_string(),
        id: item_id.to_string(),
    }))
    .await;
}

pub(crate) fn cold_view_of(meta: AgentRecord) -> AgentView {
    let seen_at = meta
        .last_active_at
        .as_deref()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|| meta.created_at.with_timezone(&Utc));
    AgentView {
        status: Status::Idle,
        seen_at,
        spent: meta.cached_spent,
        context: None,
        is_open: false,
        meta,
    }
}
