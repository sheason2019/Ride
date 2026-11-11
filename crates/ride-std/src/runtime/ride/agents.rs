//! The agents of a ride: one `agents/<id>/` directory each — its row in
//! `agent.json`, its conversation beside it — and each one's
//! [`AgentRuntime`].
//!
//! Agent names are unique across the workspace, and a write checks the other
//! rows for them. Deleting an agent takes its sub-agents and their
//! directories with it.

use super::Ride;
use crate::runtime::agent_runtime::AgentRuntime;
use crate::runtime::error::RideError;
use crate::runtime::store::{AGENT, Store, model::agents};
use chrono::Utc;
use std::sync::Arc;
use uuid::Uuid;

impl Ride {
    /// Agent `id`, made on its first use, going on from the conversation it
    /// keeps.
    pub async fn agent(&self, id: &str) -> Result<Arc<AgentRuntime>, RideError> {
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
        let runtime = AgentRuntime::open(
            id,
            self.store.clone(),
            self.settings.clone(),
            self.tools.clone(),
            self.changes.clone(),
            self.me.clone(),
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
            .all_agents()
            .await?
            .into_iter()
            .find(|agent| agent.name == name))
    }

    /// Every ordinary agent, in the order they were created. Narrators are
    /// agents too, but they are listed through their own view.
    pub async fn agents(&self) -> Result<Vec<agents::Model>, RideError> {
        Ok(self
            .all_agents()
            .await?
            .into_iter()
            .filter(|agent| agent.role == agents::AGENT_ROLE)
            .collect())
    }

    /// Every agent row, Narrators included.
    pub(crate) async fn all_agents(&self) -> Result<Vec<agents::Model>, RideError> {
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
    /// loop in flight is stopped first. A Narrator is deleted through its
    /// save's own path, so its cast and logs go with it.
    pub async fn delete_agent(&self, id: &str) -> Result<Vec<String>, RideError> {
        if self
            .agent_record(id)
            .await
            .is_ok_and(|record| record.is_narrator())
        {
            Box::pin(self.delete_narrator(id)).await?;
            return Ok(vec![id.to_string()]);
        }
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
        let all = self.all_agents().await?;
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
    /// conversation, its persona, memory, cast and logs.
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
            role: agents::AGENT_ROLE.to_string(),
            story_id: None,
            archived: false,
        };
        let home = self.home_for(&record.id, parent).await?;
        self.store.write(&home.join(AGENT), &record).await?;
        let _ = self.changes.send(record.id.clone());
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
        Ok(home.join(crate::runtime::store::SUB_AGENTS).join(id))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel_types::{ContentBlock, Role};
    use crate::runtime::agent_runtime::Prompt;

    async fn create(ride: &Ride, name: &str, parent: Option<&str>) -> Arc<AgentRuntime> {
        let id = ride
            .create_agent(name, None, None, parent)
            .await
            .unwrap()
            .id;
        ride.agent(&id).await.unwrap()
    }

    #[tokio::test]
    async fn an_agent_row_carries_its_record() {
        let ride = Ride::bare().await;
        let alice = create(&ride, "alice", None).await;
        alice.set_description("does the thing").await.unwrap();
        alice.rename("alice2").await.unwrap();

        let record = alice.record().await.unwrap();
        assert_eq!(record.name, "alice2");
        assert_eq!(record.description.as_deref(), Some("does the thing"));
        assert_eq!(ride.agent_named("alice2").await.unwrap(), Some(record));
        assert!(ride.agent("missing").await.is_err());
    }

    #[tokio::test]
    async fn two_agents_cannot_share_a_name() {
        let ride = Ride::bare().await;
        let alice = create(&ride, "alice", None).await;
        let bob = create(&ride, "bob", None).await;
        let taken = |result| matches!(result, Err(RideError::AgentNameTaken { .. }));
        assert!(taken(
            ride.create_agent("alice", None, None, None).await.map(drop)
        ));
        assert!(taken(bob.rename("alice").await));
        alice.rename("alice").await.unwrap();
    }

    #[tokio::test]
    async fn deleting_an_agent_takes_its_sub_agents() {
        let ride = Ride::bare().await;
        let create = async |name, parent| {
            ride.create_agent(name, None, None, parent)
                .await
                .unwrap()
                .id
        };
        let parent = create("parent", None).await;
        let child = create("child", Some(parent.as_str())).await;
        let other = create("other", None).await;
        for id in [&parent, &child, &other] {
            let content = vec![ContentBlock::Text { text: "x".into() }];
            let prompt =
                Prompt::Provider(crate::kernel_types::Prompt::new(Role::ToolResult, content));
            let agent = ride.agent(id).await.unwrap();
            agent
                .history()
                .append(Uuid::now_v7(), None, prompt)
                .await
                .unwrap();
        }

        let mut deleted = ride.delete_agent(&parent).await.unwrap();
        deleted.sort();
        let mut expected = vec![parent.clone(), child.clone()];
        expected.sort();
        assert_eq!(deleted, expected);
        assert!(ride.agent(&child).await.is_err());
        assert!(!ride.store.agent(&parent).exists());
        let other = ride.agent(&other).await.unwrap();
        assert_eq!(other.history().entries().len(), 1);
    }
}
