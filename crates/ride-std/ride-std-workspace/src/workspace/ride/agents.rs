//! The agents of a ride: one `agents/<id>/` directory each — its row in
//! `agent.json`, its conversation beside it — and each one's
//! [`AgentRuntime`].
//!
//! Agent names are unique across the workspace, and a write checks the other
//! rows for them. Deleting an agent takes its sub-agents and their
//! directories with it.

use super::Ride;
use crate::workspace::conversation::{AgentRuntime, History};
use crate::workspace::error::RideError;
use crate::workspace::store::{AGENT, Store, model::agents};
use chrono::Utc;
use std::sync::Arc;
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
            if !History::needs_recovery_on_disk(&home) {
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
    pub async fn agent_reading(&self, id: &str) -> Result<Arc<AgentRuntime>, RideError> {
        self.agent_open(id, !crate::server::is_reopening()).await
    }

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
            self.tools.clone(),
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
