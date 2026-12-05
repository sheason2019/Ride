//! Agent entity registry (`agent.json`), media, inbox/recovery orchestration,
//! and live status tracking over `ride-std::agent::event`.

use crate::agent_cmd;
use crate::agent_live::{FinishWatch, LiveAgent, add_usage};
use crate::config::{ResolvedModel, RideConfig};
use crate::error::RideError;
use crate::media::{self, Media};
use crate::persist_api;
use crate::ride::std_agent::agent::{CompactCmd, EnqueueCmd, ResumeCmd, RunConfig};
use crate::ride::std_agent::events::{AgentEvent, InboxEntry, Status};
use crate::ride::std_persist::types::RecoveryAction;
use crate::ride::std_provider::types::{ContentBlock, Prompt, Role};
use crate::server::{Ride, is_retiring};
use crate::store::{
    AGENT, AgentRecord, AgentView, Store, new_record, now_rfc3339, record_at, status_is_busy,
    unknown_agent,
};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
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
    ride: Arc<Ride>,
    pub(super) changes: broadcast::Sender<String>,
    pub(super) live: StdMutex<HashMap<String, LiveAgent>>,
    openings: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub(super) watchers: StdMutex<Vec<FinishWatch>>,
    pub(super) finished: StdMutex<VecDeque<(String, Status)>>,
}

static REGISTRY: LazyLock<std::sync::RwLock<Option<Arc<Agents>>>> =
    LazyLock::new(|| std::sync::RwLock::new(None));

pub(crate) fn install(agents: Arc<Agents>) {
    *REGISTRY.write().unwrap_or_else(|e| e.into_inner()) = Some(agents);
}

pub(crate) fn clear() {
    *REGISTRY.write().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn get() -> Result<Arc<Agents>, RideError> {
    REGISTRY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| RideError::agent("unavailable", "the workspace is not open", 503))
}

impl Agents {
    pub(crate) fn new(root: PathBuf, ride: Arc<Ride>) -> Arc<Self> {
        let store = Store::new(root);
        let media = Media::new(store.clone());
        Arc::new(Self {
            store,
            media,
            ride,
            changes: broadcast::channel(CHANGES).0,
            live: StdMutex::new(HashMap::new()),
            openings: Mutex::new(HashMap::new()),
            watchers: StdMutex::new(Vec::new()),
            finished: StdMutex::new(VecDeque::new()),
        })
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    pub(crate) fn media(&self) -> &Media {
        &self.media
    }

    pub(crate) fn config(&self) -> Arc<RideConfig> {
        self.ride.config()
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

    pub(crate) async fn record(&self, id: &str) -> Result<AgentRecord, RideError> {
        let home = self.store.agent_home(id).ok_or_else(|| unknown_agent(id))?;
        record_at(&self.store, &home).await
    }

    pub(crate) async fn rows(&self) -> Result<Vec<AgentRecord>, RideError> {
        self.store.agent_rows().await
    }

    pub(crate) async fn named(&self, name: &str) -> Result<Option<AgentRecord>, RideError> {
        Ok(self.rows().await?.into_iter().find(|row| row.name == name))
    }

    pub(crate) async fn create(&self, ask: CreateAgent<'_>) -> Result<AgentRecord, RideError> {
        let cfg = self.ride.config();
        let model = ask
            .model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .or_else(|| cfg.default_model().map(str::to_string));
        let name = ask.name.trim();
        if !name.is_empty() {
            return self.insert(name, model.as_deref(), &ask).await;
        }
        for _ in 0..8 {
            let generated = format!("agent-{}", &Uuid::new_v4().simple().to_string()[..8]);
            match self.insert(&generated, model.as_deref(), &ask).await {
                Ok(record) => return Ok(record),
                Err(RideError::Agent { code, .. }) if code == "agent_name_taken" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(RideError::agent(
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
    ) -> Result<AgentRecord, RideError> {
        let cfg = self.ride.config();
        cfg.check_model(model)?;
        let effort = cfg.check_effort(model, ask.effort)?;
        let _naming = self.store.naming().await;
        if self.named(name).await?.is_some() {
            return Err(RideError::agent(
                "agent_name_taken",
                format!("agent name `{name}` is already taken"),
                409,
            ));
        }
        let record = new_record(
            name,
            model.map(str::to_string),
            effort.map(|e| crate::config::effort_name(e).to_string()),
            ask.parent_id.map(str::to_string),
            ask.media_owner.map(str::to_string),
            ask.subagent,
        );
        let home = self.store.agent(&record.id);
        self.store.write(&home.join(AGENT), &record).await?;
        let _ = self.changes.send(record.id.clone());
        Ok(record)
    }

    pub(crate) async fn update(
        &self,
        id: &str,
        config_changed: bool,
        change: impl FnOnce(&mut AgentRecord) -> Result<(), RideError>,
    ) -> Result<(), RideError> {
        let home = self.store.agent_home(id).ok_or_else(|| unknown_agent(id))?;
        self.store
            .modify(&home.join(AGENT), change)
            .await?
            .ok_or_else(|| unknown_agent(id))?;
        if config_changed && let Ok(row) = self.record(id).await {
            agent_cmd::emit_config(id, &row).await;
        }
        let _ = self.changes.send(id.to_string());
        Ok(())
    }

    pub(crate) async fn delete(&self, id: &str) -> Result<(), RideError> {
        let home = self.store.agent_home(id).ok_or_else(|| unknown_agent(id))?;
        let _held = self.one_at_a_time(id).await;
        self.cancel_recovery(id);
        agent_cmd::close(id).await;
        let _ = agent_cmd::emit_event(&AgentEvent::AgentDeleted(id.to_string())).await;
        self.store.remove_dir(&home).await?;
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| w.agent_id != id);
        let _ = self.changes.send(id.to_string());
        drop(_held);
        if let Ok(mut openings) = self.openings.try_lock() {
            openings.remove(id);
        }
        Ok(())
    }

    pub(crate) async fn delete_subtree(&self, id: &str) -> Result<Vec<String>, RideError> {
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
                Err(RideError::Agent { code, .. }) if code == "unknown_agent" => continue,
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
    ) -> Result<(), RideError> {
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
        let row = self.record(id).await?;
        agent_cmd::emit_config(id, &row).await;
        let boot =
            persist_api::bootstrap(id, Utc::now().timestamp(), &now_rfc3339(), !settle).await?;
        let action = if let Some(boot) = boot {
            let status = boot
                .status
                .filter(|s| settle || !status_is_busy(s))
                .unwrap_or(Status::Idle);
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            entry.is_open = true;
            entry.status = Some(status);
            entry.spent = boot.spent;
            entry.last_active_at = boot.last_active_at;
            entry.pending_inbox = boot.inbox;
            boot.action
        } else {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            entry.is_open = true;
            entry.status.get_or_insert(Status::Idle);
            RecoveryAction::None
        };
        self.schedule_recovery(id, action);
        if settle {
            self.resume_inbox(id).await;
        }
        let _ = self.changes.send(id.to_string());
        Ok(())
    }

    pub(crate) async fn recover_interrupted(self: &Arc<Self>) {
        for id in persist_api::pending_recovery().await {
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
            crate::network::sleep(std::time::Duration::from_millis(recovery_delay_ms())).await;
            let cancelled = {
                let live = agents.live.lock().unwrap_or_else(|e| e.into_inner());
                live.get(&agent_id)
                    .is_none_or(|e| e.recovery_generation != generation)
            };
            let interrupted = matches!(
                persist_api::summary(&agent_id).await.and_then(|s| s.status),
                Some(Status::Interrupted)
            );
            if cancelled || interrupted || is_retiring() {
                return;
            }
            let config = match agents.resolve_run_config(&agent_id).await {
                Ok((_, config)) => config,
                Err(err) => {
                    let _ =
                        agent_cmd::emit_status(&agent_id, &Status::Failed(err.to_string())).await;
                    return;
                }
            };
            let res = match action {
                RecoveryAction::ResumeAnswering => {
                    agent_cmd::resume(ResumeCmd {
                        agent_id: agent_id.clone(),
                        config,
                    })
                    .await
                }
                RecoveryAction::ResumeCompacting => {
                    agent_cmd::compact(CompactCmd {
                        agent_id: agent_id.clone(),
                        config,
                    })
                    .await
                }
                RecoveryAction::None => Ok(()),
            };
            if let Err(err) = res {
                let _ = agent_cmd::emit_status(&agent_id, &Status::Failed(err.to_string())).await;
            }
        }));
    }

    pub(crate) async fn recover_agent(self: &Arc<Self>, id: &str) {
        if is_retiring() || self.store.agent_home(id).is_none() {
            return;
        }
        match persist_api::bootstrap(id, Utc::now().timestamp(), &now_rfc3339(), false).await {
            Ok(Some(boot)) => {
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
            Ok(None) => {}
            Err(err) => {
                eprintln!("warning: agent {id} detached turn was not repaired: {err}");
            }
        }
    }

    pub(crate) async fn view(
        self: &Arc<Self>,
        id: &str,
        open: bool,
    ) -> Result<AgentView, RideError> {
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
        Ok(self.open_view(meta).await)
    }

    pub(crate) async fn views(self: &Arc<Self>) -> Result<Vec<AgentView>, RideError> {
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
                views.push(self.open_view(row).await);
            } else {
                views.push(cold_view_of(row));
            }
        }
        Ok(views)
    }

    async fn open_view(&self, meta: AgentRecord) -> AgentView {
        let summary = persist_api::summary(&meta.id).await;
        let (live_status, context, writing_spent, seen_at) = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.get(&meta.id);
            let live_status = entry.and_then(|e| e.status.clone());
            let context = entry.and_then(|e| e.context);
            let writing_spent = entry.map(LiveAgent::spent_with_writing).unwrap_or_default();
            let last_at = entry.and_then(|e| e.last_active_at.clone());
            (live_status, context, writing_spent, last_at)
        };
        let status = if let Some(ref s) = live_status
            && status_is_busy(s)
        {
            s.clone()
        } else {
            summary
                .as_ref()
                .and_then(|s| s.status.clone())
                .or(live_status)
                .unwrap_or(Status::Idle)
        };
        let spent = summary
            .as_ref()
            .map(|s| {
                let mut total = s.spent;
                if let Some(w) = self
                    .live
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&meta.id)
                    .and_then(|e| e.writing)
                {
                    add_usage(&mut total, w);
                }
                total
            })
            .unwrap_or(writing_spent);
        let active_str = summary
            .as_ref()
            .and_then(|s| s.last_active_at.clone())
            .or(seen_at)
            .or_else(|| meta.last_active_at.clone());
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

    pub(crate) async fn resolve_run_config(
        &self,
        id: &str,
    ) -> Result<(ResolvedModel, RunConfig), RideError> {
        let row = self.record(id).await?;
        let model_name = row.model.clone().ok_or_else(|| {
            RideError::agent("no_model", format!("agent `{id}` has no model"), 400)
        })?;
        let resolved = self.ride.config().resolve_model(&model_name)?;
        let run_cfg = agent_cmd::run_config(&row, &resolved);
        Ok((resolved, run_cfg))
    }

    async fn current_status(&self, id: &str) -> Status {
        let live = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .and_then(|l| l.status.clone());
        if let Some(ref s) = live
            && status_is_busy(s)
        {
            return s.clone();
        }
        persist_api::summary(id)
            .await
            .and_then(|s| s.status)
            .or(live)
            .unwrap_or(Status::Idle)
    }

    pub(crate) async fn post(
        self: &Arc<Self>,
        id: &str,
        content: Vec<ContentBlock>,
        mut extra: Map<String, Value>,
        notification: bool,
    ) -> Result<Uuid, RideError> {
        let decoded = media::check_images(&content).map_err(|usage| RideError::Usage { usage })?;
        self.open_agent(id, false).await?;
        let content = self.media.externalize_decoded(id, content, decoded).await;
        if !notification {
            normalize_ingest_extra(&mut extra, now_rfc3339());
        }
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
        agent_cmd::emit_inbox_queued(id, entry.clone()).await?;
        let run_cfg = match self.resolve_run_config(id).await {
            Ok((_, cfg)) => cfg,
            Err(RideError::Agent { code, .. }) if code == "no_model" => {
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
                agent_cmd::emit_inbox_removed(id, &item_str).await;
                return Err(err);
            }
        };
        let current = self.current_status(id).await;
        let wake = if !notification {
            self.cancel_recovery(id);
            if current != Status::Answering {
                let _ = agent_cmd::emit_status(id, &Status::Answering).await;
            }
            true
        } else {
            current != Status::Interrupted
        };
        if wake {
            if !notification && !status_is_busy(&current) {
                self.enqueue_pending_before(id, &item_str, &run_cfg).await;
            }
            let prompt = Prompt {
                role: Role::User,
                content,
                extra_json: entry.extra_json.clone(),
            };
            if let Err(err) = agent_cmd::enqueue(EnqueueCmd {
                agent_id: id.to_string(),
                item_id: item_str.clone(),
                prompt,
                created_at: now_rfc3339(),
                notification,
                config: run_cfg,
            })
            .await
            {
                agent_cmd::emit_inbox_removed(id, &item_str).await;
                return Err(err);
            }
        }
        let _ = self.changes.send(id.to_string());
        Ok(item_id)
    }

    async fn enqueue_pending_before(&self, id: &str, exclude_id: &str, config: &RunConfig) {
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
        for entry in entries {
            let prompt = Prompt {
                role: Role::User,
                content: entry.content,
                extra_json: entry.extra_json,
            };
            let _ = agent_cmd::enqueue(EnqueueCmd {
                agent_id: id.to_string(),
                item_id: entry.id,
                prompt,
                created_at: now_rfc3339(),
                notification: entry.notification,
                config: config.clone(),
            })
            .await;
        }
    }

    pub(crate) async fn resume_inbox(self: &Arc<Self>, id: &str) {
        let entries = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|l| l.pending_inbox.clone())
            .unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let Ok((_, config)) = self.resolve_run_config(id).await else {
            return;
        };
        let stopped = self.current_status(id).await == Status::Interrupted;
        let active = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .and_then(|l| l.active_item.clone());
        let mut wake = false;
        for entry in entries {
            if active.as_deref() == Some(entry.id.as_str()) {
                continue;
            }
            if entry.notification && stopped {
                continue;
            }
            wake = true;
            let prompt = Prompt {
                role: Role::User,
                content: entry.content,
                extra_json: entry.extra_json,
            };
            let _ = agent_cmd::enqueue(EnqueueCmd {
                agent_id: id.to_string(),
                item_id: entry.id,
                prompt,
                created_at: now_rfc3339(),
                notification: entry.notification,
                config: config.clone(),
            })
            .await;
        }
        if wake {
            let _ = self.changes.send(id.to_string());
        }
    }

    pub(crate) async fn interrupt(self: &Arc<Self>, id: &str) -> Result<(), RideError> {
        self.open_agent(id, false).await?;
        self.cancel_recovery(id);
        agent_cmd::interrupt(id).await;
        let _ = persist_api::interrupt(id, &now_rfc3339()).await;
        if self.live_status(id) != Some(Status::Interrupted) {
            let _ = agent_cmd::emit_status(id, &Status::Interrupted).await;
        }
        let _ = self.changes.send(id.to_string());
        Ok(())
    }

    pub(crate) async fn compact(self: &Arc<Self>, id: &str) -> Result<(), RideError> {
        self.open_agent(id, false).await?;
        let (_, config) = self.resolve_run_config(id).await?;
        agent_cmd::compact(CompactCmd {
            agent_id: id.to_string(),
            config,
        })
        .await
    }

    pub(crate) async fn withdraw(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<Option<InboxEntry>, RideError> {
        self.open_agent(id, false).await?;
        let withdrawn_id = agent_cmd::withdraw(id).await;
        let entry = {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let entry = live.entry(id.to_string()).or_default();
            match withdrawn_id {
                Some(ref target) => entry
                    .pending_inbox
                    .iter()
                    .position(|e| e.id == *target)
                    .map(|pos| entry.pending_inbox.remove(pos)),
                None => {
                    let active = entry.active_item.as_deref();
                    entry
                        .pending_inbox
                        .iter()
                        .rposition(|e| !e.notification && Some(e.id.as_str()) != active)
                        .map(|pos| entry.pending_inbox.remove(pos))
                }
            }
        };
        if let Some(ref removed) = entry {
            agent_cmd::emit_inbox_removed(id, &removed.id).await;
            let _ = self.changes.send(id.to_string());
        }
        Ok(entry)
    }

    pub(crate) async fn watch_finish(
        self: &Arc<Self>,
        agent_id: &str,
        item_id: &str,
        sink: &str,
    ) -> Result<(), RideError> {
        self.open_agent(agent_id, false).await?;
        let finished_status = {
            self.finished
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .rev()
                .find(|(id, _)| id == item_id)
                .map(|(_, status)| status.clone())
        };
        if let Some(status) = finished_status {
            let answer = if matches!(status, Status::Idle) {
                persist_api::last_answer(agent_id).await
            } else {
                None
            };
            agent_cmd::notify_task_finish(sink, agent_id, item_id, &status, answer).await;
            return Ok(());
        }
        let taken = self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .is_some_and(|l| l.active_item.as_deref() == Some(item_id));
        self.watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(FinishWatch {
                agent_id: agent_id.to_string(),
                item_id: item_id.to_string(),
                sink: sink.to_string(),
                taken,
            });
        Ok(())
    }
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

fn recovery_delay_ms() -> u64 {
    std::env::var("RIDE_RECOVERY_DELAY_MS")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(RECOVERY_DELAY_MS)
}

fn normalize_ingest_extra(extra: &mut Map<String, Value>, time: String) {
    extra.entry("source").or_insert_with(|| json!("unknown"));
    extra.entry("time").or_insert(Value::String(time));
}
