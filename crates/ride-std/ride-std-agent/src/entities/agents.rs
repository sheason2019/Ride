//! Agent entity registry (`agent.json`), inbox/recovery orchestration, and
//! views backed strictly by `crate::storage` (`ConversationStore`) when open.

use super::live::LiveAgent;
use super::live::add_usage;
use super::store::{AGENT, AgentRecord, AgentView, Store, new_record, record_at};
use crate::contract::{
    AgentEvent, InboxEntry, InboxQueuedEvent, InboxRemovedEvent, Status, StatusChangedEvent,
};
use crate::contract::{ContentBlock, Prompt, Role};
use crate::foundation::{AgentError, is_retiring, now_rfc3339, sleep, unknown_agent};
use crate::media;
use crate::model_cache::{self, RunConfig};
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
    pub group: Option<&'a str>,
    pub extra_json: Option<&'a str>,
}

pub(crate) struct Agents {
    pub(super) store: Store,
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
        Arc::new(Self {
            store,
            changes: broadcast::channel(CHANGES).0,
            live: StdMutex::new(HashMap::new()),
            openings: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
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
        model_cache::ensure_fresh_for(ask.model).await;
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
            ask.group.map(str::to_string),
            ask.extra_json.map(str::to_string),
        );
        let home = self.store.agent(&record.id);
        self.store.write(&home.join(AGENT), &record).await?;
        crate::bus::emit_event(&AgentEvent::AgentCreated(record.id.clone())).await;
        let _ = self.changes.send(record.id.clone());
        Ok(record)
    }

    pub(crate) async fn validate_name_change(
        &self,
        id: &str,
        raw_name: &str,
    ) -> Result<String, AgentError> {
        let name = raw_name.trim();
        if name.is_empty() {
            return Err(AgentError::agent("usage", "an agent needs a name", 400));
        }
        if let Some(other) = self.named(name).await?
            && other.id != id
        {
            return Err(AgentError::agent(
                "agent_name_taken",
                format!("agent name `{name}` is already taken"),
                409,
            ));
        }
        Ok(name.to_string())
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
        let _initial = self.store.agent_dir(id).ok_or_else(|| unknown_agent(id))?;
        let _held = self.one_at_a_time(id).await;
        let home = self.store.agent_dir(id).ok_or_else(|| unknown_agent(id))?;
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

    pub(crate) async fn open_agent(
        self: &Arc<Self>,
        id: &str,
        settle: bool,
    ) -> Result<(), AgentError> {
        if crate::storage::is_open(id) {
            return Ok(());
        }
        let _one = self.one_at_a_time(id).await;
        if crate::storage::is_open(id) {
            return Ok(());
        }
        let _ = self.record(id).await?;
        let boot = crate::storage::bootstrap(id, Utc::now().timestamp(), &now_rfc3339(), !settle)
            .await
            .map_err(|f| AgentError::agent(f.code, f.message, f.status.unwrap_or(500)))?;
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            if entry.context.is_none() {
                entry.context = boot.context;
            }
        }
        for ev in &boot.events {
            crate::bus::notify_event_projected(ev).await;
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
            sleep(std::time::Duration::from_millis(RECOVERY_DELAY_MS)).await;
            let gen_mismatch = {
                let live = agents.live.lock().unwrap_or_else(|e| e.into_inner());
                live.get(&agent_id)
                    .is_none_or(|e| e.recovery_generation != generation)
            };
            let interrupted = crate::storage::live_status(&agent_id) == Some(Status::Interrupted);
            if gen_mismatch || interrupted || is_retiring() {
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
        if is_retiring() || self.store.agent_home(id).is_none() {
            return;
        }
        match crate::storage::bootstrap(id, Utc::now().timestamp(), &now_rfc3339(), false).await {
            Ok(boot) => {
                {
                    let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = live.entry(id.to_string()).or_default();
                    if entry.context.is_none() {
                        entry.context = boot.context;
                    }
                }
                for ev in &boot.events {
                    crate::bus::notify_event_projected(ev).await;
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
        if !crate::storage::is_open(id) {
            return Ok(cold_view_of(meta));
        }
        Ok(self.open_view(meta))
    }

    pub(crate) async fn views(self: &Arc<Self>) -> Result<Vec<AgentView>, AgentError> {
        let rows = self.rows().await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            if crate::storage::is_open(&row.id) {
                views.push(self.open_view(row));
            } else {
                views.push(cold_view_of(row));
            }
        }
        Ok(views)
    }

    fn open_view(&self, meta: AgentRecord) -> AgentView {
        let (storage_status, mut spent, seen_at) =
            crate::storage::live_summary(&meta.id).unwrap_or((None, meta.cached_spent, None));
        let (context, writing) = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.get(&meta.id);
            (entry.and_then(|e| e.context), entry.and_then(|e| e.writing))
        };
        if let Some(writing) = writing {
            add_usage(&mut spent, writing);
        }
        let status = storage_status.unwrap_or(Status::Idle);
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
        model_cache::ensure_fresh_for(row.model.as_deref()).await;
        model_cache::resolve_run_config(
            &row.id,
            row.model.as_deref(),
            row.effort.as_deref(),
            row.group.as_deref(),
        )
    }

    fn current_status(&self, id: &str) -> Status {
        crate::storage::live_status(id).unwrap_or(Status::Idle)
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
        let content = media::externalize_decoded(id, content, decoded);
        let extra_json = (!extra.is_empty())
            .then(|| serde_json::to_string(&extra).ok())
            .flatten();
        let content =
            crate::bus::prompt_ingest(id, content, notification, extra_json.clone()).await;
        let item_id = Uuid::now_v7();
        let item_str = item_id.to_string();
        let entry = InboxEntry {
            id: item_str.clone(),
            role: Role::User,
            content: content.clone(),
            sent_at: Utc::now().to_rfc3339(),
            extra_json,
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
            !matches!(current, Status::Interrupted | Status::Failed(_))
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
                created_at: now_rfc3339(),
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
                created_at: now_rfc3339(),
                notification: entry.notification,
                config: config.clone(),
            });
        }
    }

    fn enqueue_pending_before(&self, id: &str, exclude_id: &str, config: &RunConfig) {
        let entries: Vec<InboxEntry> = crate::storage::inbox_of(id)
            .into_iter()
            .filter(|e| e.id != exclude_id)
            .collect();
        self.enqueue_entries(id, entries, config);
    }

    pub(crate) async fn resume_inbox(self: &Arc<Self>, id: &str) {
        let entries = crate::storage::inbox_of(id);
        let active = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.get(id).and_then(|l| l.active_item.clone())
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
        if let Ok(events) = crate::storage::interrupt(id, &now_rfc3339()).await {
            for ev in &events {
                crate::bus::notify_event_projected(ev).await;
            }
        }
        if crate::storage::live_status(id) != Some(Status::Interrupted) {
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
        let active = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.get(id).and_then(|l| l.active_item.clone())
        };
        let inbox = crate::storage::inbox_of(id);
        let entry = match withdrawn_id.as_deref().or(item_id) {
            Some(target) => inbox.into_iter().find(|e| {
                !e.notification && active.as_deref() != Some(e.id.as_str()) && e.id == target
            }),
            None => inbox
                .into_iter()
                .rev()
                .find(|e| !e.notification && active.as_deref() != Some(e.id.as_str())),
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
        let active = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.get(id).and_then(|l| l.active_item.clone())
        };
        let mut entries = crate::storage::inbox_of(id);
        let exists = active.as_deref() != Some(item_id) && entries.iter().any(|e| e.id == item_id);
        if !exists {
            return Ok(());
        }
        let config = self.resolve_run_config(id).await?;
        self.cancel_recovery(id);
        let was_busy = status_is_busy(&self.current_status(id));
        runtime::interrupt(id).await;
        if was_busy && let Ok(events) = crate::storage::interrupt(id, &now_rfc3339()).await {
            for ev in &events {
                crate::bus::notify_event_projected(ev).await;
            }
        }
        if let Some(pos) = entries.iter().position(|e| e.id == item_id) {
            let chosen = entries.remove(pos);
            entries.insert(0, chosen);
        }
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
