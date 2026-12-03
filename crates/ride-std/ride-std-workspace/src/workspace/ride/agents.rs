//! The agents of a ride: one `agents/<id>/` directory each — its row in
//! `agent.json`, its conversation beside it — and each one's
//! [`AgentRuntime`].
//!
//! Agent names are unique across the workspace, and a write checks the other
//! rows for them. Deleting an agent takes its sub-agents and their
//! directories with it.

use super::Ride;
use crate::doc::error::RideError;
use crate::doc::types_ext::Extra;
use crate::ride::std_provider::types::{ContentBlock, Role};
use crate::workspace::conversation::{
    AgentRuntime, AgentRuntimeEvent, Ending, History, InboxItem, Prompt, State, wait_for_item,
};
use crate::workspace::engine::{Entry, Status};
use crate::workspace::store::{AGENT, Store, model::agents};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::sync::Arc;
use tokio::sync::broadcast;
use uuid::Uuid;

impl Ride {
    /// Reopens every agent whose conversation on disk holds a run a dead
    /// process left busy, so the repair and the turn it resumes are what a
    /// cold boot comes up over. What it reads first is the snapshot alone —
    /// no document is opened, no lock taken — so the agents with nothing to
    /// recover cost one file read each, and an agent that cannot be opened
    /// is a warning rather than a daemon that never comes up.
    pub async fn recover_interrupted_agents(&self) {
        let rows = match self.store.agent_rows().await {
            Ok(rows) => rows,
            Err(err) => {
                eprintln!("warning: the agents could not be listed for recovery: {err}");
                return;
            }
        };
        for row in rows {
            let Ok(Some(home)) = self.store.agent_home(&row.id).await else {
                continue;
            };
            if !History::needs_recovery_on_disk(&home).await {
                continue;
            }
            if let Err(err) = self.agent(&row.id).await {
                eprintln!("warning: agent {} was not recovered: {err}", row.id);
            }
        }
    }

    /// Agent `id`, made on its first use, going on from the conversation it
    /// keeps.
    pub async fn agent(&self, id: &str) -> Result<Arc<AgentRuntime>, RideError> {
        self.agent_open(id, !crate::server::is_reopening()).await
    }

    /// Agent `id` for a reader: a stream or a listing reads the
    /// conversation, it does not own the run. During a lifecycle rebuild the
    /// busy state stays exactly as it is — the run belongs to the retiring
    /// instance — but on a fresh boot nobody owns it, so a reader that opens
    /// first says what a writer would: nobody is answering this.
    async fn agent_open(&self, id: &str, settle: bool) -> Result<Arc<AgentRuntime>, RideError> {
        if let Some(runtime) = self.runtimes.lock().await.get(id) {
            return Ok(runtime.clone());
        }
        // The open runs without the map held, one opener at a time: whoever
        // waits finds it made, and no other agent waits on this one's
        // conversation.
        let _one = self.one_at_a_time(id).await;
        if let Some(runtime) = self.runtimes.lock().await.get(id) {
            return Ok(runtime.clone());
        }
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("ride: opening agent {id} settle={settle}");
        }
        let runtime = AgentRuntime::open(
            id,
            self.store.clone(),
            self.settings.clone(),
            self.changes.clone(),
            self.me.clone(),
            settle,
        )
        .await?;
        let runtime = Arc::new(runtime);
        self.runtimes
            .lock()
            .await
            .insert(id.to_string(), runtime.clone());
        // An agent that just opened is one the pass that takes conversations
        // in has to watch: what a client wrote before its runtime stood —
        // the daemon restarting over a document, a first message to a cold
        // agent — is waiting in its inbox, and no subscription could have
        // heard a write older than itself.
        let _ = self.changes.send(id.to_string());
        Ok(runtime)
    }

    /// The agent's own turn: held while a runtime of `id` is opened or taken
    /// out, so each is made once though the map of them is not held across
    /// the work.
    pub(crate) async fn one_at_a_time(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut openings = self.openings.lock().await;
            openings.entry(id.to_string()).or_default().clone()
        };
        gate.lock_owned().await
    }

    /// What is written about agent `id`, without opening its runtime.
    /// The agents a runtime is already open for, in no order: what a pass
    /// over them reads without opening anything. A cold agent is not opened
    /// for the asking — it opens when someone comes for it.
    pub async fn opened(&self) -> Vec<Arc<AgentRuntime>> {
        self.runtimes.lock().await.values().cloned().collect()
    }

    /// Agent `id` if a runtime of it already stands: what the persistence
    /// module's events are answered with. An agent nobody opened is not opened
    /// here — its conversation has no run to settle and no queue to hand a turn
    /// to, and waking it would spend a snapshot for nothing.
    pub(crate) async fn opened_agent(&self, id: &str) -> Option<Arc<AgentRuntime>> {
        self.runtimes.lock().await.get(id).cloned()
    }

    pub async fn agent_record(&self, id: &str) -> Result<agents::Model, RideError> {
        agent_record(&self.store, id).await
    }

    /// Where agent `id` keeps its files.
    pub(crate) async fn agent_home(&self, id: &str) -> Result<std::path::PathBuf, RideError> {
        agent_home(&self.store, id).await
    }

    /// The agent named `name`, if there is one.
    pub async fn agent_named(&self, name: &str) -> Result<Option<agents::Model>, RideError> {
        Ok(self
            .agents()
            .await?
            .into_iter()
            .find(|agent| agent.name == name))
    }

    /// Every agent, in the order they were created.
    pub async fn agents(&self) -> Result<Vec<agents::Model>, RideError> {
        self.store.agent_rows().await
    }

    pub async fn create_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        parent: Option<&str>,
    ) -> Result<agents::Model, RideError> {
        let model = model
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .or_else(|| self.settings.config().default_model().map(str::to_string));
        let name = name.trim();
        if !name.is_empty() {
            return self.insert(name, model.as_deref(), effort, parent).await;
        }
        for _ in 0..8 {
            let generated = format!("agent-{}", &Uuid::new_v4().simple().to_string()[..8]);
            match self
                .insert(&generated, model.as_deref(), effort, parent)
                .await
            {
                Ok(record) => return Ok(record),
                Err(RideError::AgentNameTaken { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(RideError::AgentNameTaken {
            name: "agent".into(),
        })
    }

    /// Deletes an agent and its sub-agents, and returns every id deleted. A
    /// loop in flight is stopped first.
    pub async fn delete_agent(&self, id: &str) -> Result<Vec<String>, RideError> {
        let family = self.family(id).await?;
        // One at a time per agent: a delete and an open of the same agent
        // take turns, so nothing is made again for a directory on its way
        // out.
        let held: Vec<_> = {
            let mut taken = Vec::new();
            for id in &family {
                taken.push(self.one_at_a_time(id).await);
            }
            taken
        };
        // Held until the directories are gone, so no agent is made again
        // meanwhile.
        let mut runtimes = self.runtimes.lock().await;
        let removed: Vec<_> = family.iter().filter_map(|id| runtimes.remove(id)).collect();
        for runtime in &removed {
            runtime.stop().await;
        }
        // The document is released with the runtime, before its directory
        // goes: a writer still holding the file the delete removes is how a
        // deleted agent's snapshot grows back.
        for runtime in &removed {
            runtime.history().close().await;
        }
        for id in &family {
            self.remove_agent_files(id).await;
            let _ = self.changes.send(id.clone());
        }
        drop(held);
        if let Ok(mut openings) = self.openings.try_lock() {
            openings.retain(|id, _| !family.contains(id));
        }
        Ok(family)
    }

    /// Agent `id` and its sub-agents, all the way down.
    async fn family(&self, id: &str) -> Result<Vec<String>, RideError> {
        let all = self.agents().await?;
        if !all.iter().any(|agent| agent.id == id) {
            return Err(RideError::UnknownAgent { id: id.to_string() });
        }
        let mut family = vec![id.to_string()];
        let mut next = 0;
        while let Some(parent) = family.get(next).cloned() {
            let children = all
                .iter()
                .filter(|agent| agent.parent_id.as_ref() == Some(&parent));
            family.extend(children.map(|agent| agent.id.clone()));
            next += 1;
        }
        Ok(family)
    }

    /// Drops everything agent `id` keeps of its own: its row, its
    /// conversation, its persona and its memory.
    pub(crate) async fn remove_agent_files(&self, id: &str) {
        if let Ok(Some(home)) = self.store.agent_home(id).await {
            let _ = self.store.remove_dir(&home).await;
        }
    }

    async fn insert(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        parent: Option<&str>,
    ) -> Result<agents::Model, RideError> {
        self.settings.check_model(model)?;
        let effort = self.settings.check_effort(model, effort)?;
        let _naming = self.store.naming().await;
        if self.agent_named(name).await?.is_some() {
            return Err(RideError::AgentNameTaken {
                name: name.to_string(),
            });
        }
        let record = agents::Model {
            id: Uuid::new_v4().to_string(),
            name: name.to_string(),
            model: model.map(str::to_string),
            effort: effort.map(|effort| effort.name().to_string()),
            created_at: Utc::now().fixed_offset(),
            parent_id: parent.map(str::to_string),
            description: None,
            avatar: None,
            cached_spent: Default::default(),
            last_active_at: None,
        };
        let home = self.home_for(&record.id, parent).await?;
        self.store.write(&home.join(AGENT), &record).await?;
        // A cold sub-agent is not in `open_ids` yet: `change()` drops its row
        // anyway, and the notification only burns this id's throttle window.
        // Its first useful listing update comes when its run is sent.
        if parent.is_none() {
            let _ = self.changes.send(record.id.clone());
        }
        Ok(record)
    }

    /// Where a new agent keeps its files: top-level agents under `agents/`,
    /// a sub-agent in its parent's `sub-agent/` directory.
    pub(crate) async fn home_for(
        &self,
        id: &str,
        parent: Option<&str>,
    ) -> Result<std::path::PathBuf, RideError> {
        let Some(parent) = parent else {
            return Ok(self.store.agent(id));
        };
        let home = self
            .store
            .agent_home(parent)
            .await?
            .ok_or_else(|| RideError::UnknownAgent {
                id: parent.to_string(),
            })?;
        Ok(home.join(crate::workspace::store::SUB_AGENTS).join(id))
    }
}

/// One descendant in a listing, as the `sub_agents` tool reports it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Descendant {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    #[serde(serialize_with = "status_json")]
    pub(crate) status: Status,
    pub(crate) seen_at: Option<DateTime<Utc>>,
}

/// The lower-case status word the tools and the HTTP view already speak.
fn status_json<S: serde::Serializer>(status: &Status, s: S) -> Result<S::Ok, S::Error> {
    crate::doc::status::status_value(status).serialize(s)
}

/// How one task's run came to an end, as the finish notice says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finish {
    pub(crate) status: &'static str,
    pub(crate) answer: Option<String>,
    pub(crate) error: Option<String>,
}

impl Ride {
    /// A sub-agent of `parent_id`, inheriting the parent's model when the
    /// caller did not name one.
    pub(crate) async fn create_sub_agent(
        &self,
        parent_id: &str,
        name: Option<String>,
        model: Option<String>,
    ) -> Result<agents::Model, RideError> {
        let model = match model {
            Some(model) => Some(model),
            None => self.agent_record(parent_id).await?.model,
        };
        self.create_agent(
            name.as_deref().unwrap_or_default(),
            model.as_deref(),
            None,
            Some(parent_id),
        )
        .await
    }

    /// The top-level agent `agent_id` belongs to: itself when it has no parent.
    pub(crate) async fn top_agent_id(&self, agent_id: &str) -> Result<String, RideError> {
        let mut id = agent_id.to_string();
        let mut seen = std::collections::HashSet::new();
        loop {
            if !seen.insert(id.clone()) {
                break;
            }
            let Some(parent) = self.agent_record(&id).await?.parent_id else {
                break;
            };
            id = parent;
        }
        Ok(id)
    }

    /// Every agent below `agent_id`, all the way down, with its row and how it
    /// stands at this moment.
    pub(crate) async fn descendants(&self, agent_id: &str) -> Result<Vec<Descendant>, RideError> {
        let all = self.agents().await?;
        let mut ids = vec![agent_id.to_string()];
        loop {
            let before = ids.len();
            for row in &all {
                if let Some(parent) = &row.parent_id
                    && ids.contains(parent)
                    && !ids.contains(&row.id)
                {
                    ids.push(row.id.clone());
                }
            }
            if ids.len() == before {
                break;
            }
        }
        ids.retain(|id| id != agent_id);
        // Only resident agents have live status; waking every sleeping
        // child would load its whole snapshot just to answer a listing.
        let opened = self.opened().await;
        let mut rows = Vec::new();
        for id in ids {
            let record = all.iter().find(|row| row.id == id);
            let live = opened.iter().find(|agent| agent.id() == id);
            rows.push(Descendant {
                agent_id: id,
                name: record.map(|row| row.name.clone()).unwrap_or_default(),
                description: record.and_then(|row| row.description.clone()),
                status: match live {
                    Some(agent) => agent.status().await,
                    None => Status::Idle,
                },
                seen_at: match live {
                    Some(agent) => agent.last_active().await.ok().flatten(),
                    None => record
                        .and_then(|row| row.last_active_at.as_deref())
                        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                        .map(|at| at.with_timezone(&chrono::Utc)),
                },
            });
        }
        Ok(rows)
    }

    /// Deliver `content` to an agent and return the id of the queued item. A
    /// notification is delivered as it is; anything else walks the ingest
    /// chain first.
    pub(crate) async fn post(
        &self,
        agent_id: &str,
        content: Vec<ContentBlock>,
        extra: Extra,
        notification: bool,
    ) -> Result<Uuid, RideError> {
        let agent = self.agent(agent_id).await?;
        let (content, extra) = if notification {
            (content, extra)
        } else {
            // A non-notification is an untrusted turn from an external
            // source: it must walk the same ingest chain as any other.
            crate::onion::ingest_prompt(agent_id, Uuid::new_v4().to_string(), content, extra)
                .await
                .map_err(RideError::Bus)?
                .ok_or_else(|| RideError::Bus("turn refused by ingest policy".into()))?
        };
        let item = InboxItem::Prompt(content);
        let id = if notification {
            agent.notify(item, extra).await?
        } else {
            agent.send(item, extra).await?
        };
        id.parse()
            .map_err(|_| RideError::Bus("the delivery returned no item id".into()))
    }

    /// At most `limit` records of `agent_id`'s history before `before`, oldest
    /// first. The cursor is a record id, not an index: a malformed one refuses
    /// instead of silently starting over.
    pub(crate) async fn history_page(
        &self,
        agent_id: &str,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<Entry>, RideError> {
        let agent = self.agent(agent_id).await?;
        let page = agent.history().page(before, limit).await?;
        Ok(page.iter().map(crate::doc::prompt::entry).collect())
    }

    /// One record of `agent_id`'s history, by its id.
    pub(crate) async fn history_record(
        &self,
        agent_id: &str,
        id: Uuid,
    ) -> Result<Entry, RideError> {
        let agent = self.agent(agent_id).await?;
        agent
            .history()
            .record_by_id(id)
            .await
            .map(|record| crate::doc::prompt::entry(&record))
            .ok_or(RideError::UnknownRecord {
                agent_id: agent_id.to_string(),
                id,
            })
    }

    /// Case-insensitive hits of `query` in the body of `agent_id`'s history,
    /// newest first and at most `limit` of them.
    pub(crate) async fn search_history(
        &self,
        agent_id: &str,
        query: &str,
        limit: u32,
    ) -> Result<Vec<Entry>, RideError> {
        let agent = self.agent(agent_id).await?;
        let history = agent.history();
        let needle = query.to_lowercase();
        let mut hits = Vec::new();
        for at in 0..history.row_count().await {
            let Some(record) = history.record_at(at).await else {
                continue;
            };
            let entry = crate::doc::prompt::entry(&record);
            if serde_json::to_string(&entry)
                .unwrap_or_default()
                .to_lowercase()
                .contains(&needle)
            {
                hits.push(entry);
                if hits.len() >= limit as usize {
                    break;
                }
            }
        }
        Ok(hits)
    }

    /// Wait for the item `item` in `agent` to settle and say how the run
    /// ended. The agent is consumed and held for the whole wait: dropping it
    /// here would unload the very agent whose ending is watched.
    pub(crate) async fn watched_finish(
        &self,
        agent: Arc<AgentRuntime>,
        updates: broadcast::Receiver<AgentRuntimeEvent>,
        item: &str,
    ) -> Finish {
        let ended = wait_for_item(updates, item).await;
        let answer = if matches!(ended, Ok(Ending::Idle)) {
            last_answer(agent.history()).await
        } else {
            None
        };
        let error = match &ended {
            Ok(Ending::Failed(message)) | Err(message) => Some(message.clone()),
            _ => None,
        };
        let status = match &ended {
            Ok(Ending::Idle) => "idle",
            Ok(Ending::Interrupted) => "interrupted",
            Ok(Ending::Failed(_)) | Err(_) => "failed",
        };
        Finish {
            status,
            answer,
            error,
        }
    }
}

/// The answer a settled turn ended on, read backwards from the end of the
/// conversation and stopping at the turn's own prompt or a compaction — so an
/// earlier turn's answer is never relayed again. Moved from `sources/stdio.rs`.
async fn last_answer(history: &History) -> Option<String> {
    let mut at = history.row_count().await;
    while at > 0 {
        at -= 1;
        let record = history.record_at(at).await?;
        match &record.prompt {
            Prompt::Provider(prompt) if prompt.role == Role::Assistant => {
                if record.state != State::Done {
                    return None;
                }
                let text = prompt
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return (!text.trim().is_empty()).then_some(text);
            }
            Prompt::Provider(prompt) if prompt.role == Role::User => return None,
            Prompt::Compaction(_) => return None,
            _ => {}
        }
    }
    None
}

/// Where agent `id` keeps its files.
pub async fn agent_home(store: &Store, id: &str) -> Result<std::path::PathBuf, RideError> {
    store
        .agent_home(id)
        .await?
        .ok_or_else(|| RideError::UnknownAgent { id: id.to_string() })
}

/// The row of agent `id`.
pub(crate) async fn agent_record(store: &Store, id: &str) -> Result<agents::Model, RideError> {
    let home = agent_home(store, id).await?;
    store
        .read(&home.join(AGENT))
        .await?
        .ok_or_else(|| RideError::UnknownAgent { id: id.to_string() })
}
