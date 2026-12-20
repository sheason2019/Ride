//! Persistent Center-side relationship graph and finish-watch registry stored
//! under `/bundle/subagents.json`.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Relation {
    pub(crate) parent_id: String,
    pub(crate) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FinishWatch {
    pub(crate) agent_id: String,
    pub(crate) item_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct SubagentState {
    #[serde(default)]
    pub(crate) relations: HashMap<String, Relation>,
    #[serde(default)]
    pub(crate) watches: Vec<FinishWatch>,
}

pub(crate) struct StateStore {
    path: Option<PathBuf>,
    state: SubagentState,
}

impl StateStore {
    pub(crate) fn empty() -> Self {
        Self {
            path: None,
            state: SubagentState::default(),
        }
    }

    pub(crate) fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let state = read_state(&path).unwrap_or_default();
        Self {
            path: Some(path),
            state,
        }
    }

    pub(crate) fn state(&self) -> &SubagentState {
        &self.state
    }

    pub(crate) fn record_relation(&mut self, child_id: &str, parent_id: &str, name: &str) {
        self.state.relations.insert(
            child_id.to_string(),
            Relation {
                parent_id: parent_id.to_string(),
                name: name.to_string(),
            },
        );
        self.save();
    }

    pub(crate) fn add_watch(&mut self, agent_id: &str, item_id: &str) {
        if self
            .state
            .watches
            .iter()
            .any(|w| w.agent_id == agent_id && w.item_id == item_id)
        {
            return;
        }
        self.state.watches.push(FinishWatch {
            agent_id: agent_id.to_string(),
            item_id: item_id.to_string(),
        });
        self.save();
    }

    pub(crate) fn take_watches(&mut self, agent_id: &str, item_id: &str) -> Vec<String> {
        let mut ready = Vec::new();
        self.state.watches.retain(|w| {
            if w.agent_id == agent_id && w.item_id == item_id {
                ready.push(w.agent_id.clone());
                false
            } else {
                true
            }
        });
        if !ready.is_empty() {
            self.save();
        }
        ready
    }

    pub(crate) fn purge_subtree(
        &mut self,
        root_id: &str,
        extra_edges: &[(String, String)],
    ) -> Vec<String> {
        let mut by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
        for (child_id, rel) in &self.state.relations {
            by_parent
                .entry(rel.parent_id.as_str())
                .or_default()
                .push(child_id.as_str());
        }
        for (child_id, parent_id) in extra_edges {
            by_parent
                .entry(parent_id.as_str())
                .or_default()
                .push(child_id.as_str());
        }

        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(root_id.to_string());
        let mut queue: VecDeque<String> = VecDeque::new();
        queue.push_back(root_id.to_string());
        let mut descendants: Vec<String> = Vec::new();
        while let Some(current) = queue.pop_front() {
            if let Some(children) = by_parent.get(current.as_str()) {
                for &child in children {
                    if visited.insert(child.to_string()) {
                        descendants.push(child.to_string());
                        queue.push_back(child.to_string());
                    }
                }
            }
        }

        let before_watches = self.state.watches.len();
        self.state
            .watches
            .retain(|w| !visited.contains(w.agent_id.as_str()));
        let before_relations = self.state.relations.len();
        self.state.relations.retain(|child_id, rel| {
            !visited.contains(child_id) && !visited.contains(&rel.parent_id)
        });
        if self.state.relations.len() != before_relations
            || self.state.watches.len() != before_watches
        {
            self.save();
        }
        descendants
    }

    fn save(&self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(bytes) = serde_json::to_vec(&self.state) else {
            return;
        };
        let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        if std::fs::write(&temp, &bytes).is_ok() {
            let _ = std::fs::rename(&temp, path);
        }
    }
}

fn read_state(path: &Path) -> Option<SubagentState> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_store_persists_relations_watches_and_purges_full_subtree() {
        let path = std::env::temp_dir().join(format!(
            "ride-subagents-state-{}.json",
            uuid::Uuid::new_v4()
        ));
        {
            let mut store = StateStore::open(&path);
            store.record_relation("child-a", "root-a", "researcher");
            store.record_relation("child-b", "root-b", "researcher");
            store.record_relation("grandchild-b", "child-b", "reviewer");
            // Introduce a cycle to verify BFS terminates cleanly.
            store.record_relation("cycle-a", "cycle-b", "loop-a");
            store.record_relation("cycle-b", "cycle-a", "loop-b");
            store.add_watch("child-a", "item-1");
            store.add_watch("child-b", "item-2");
            store.add_watch("grandchild-b", "item-3");
        }

        let mut reloaded = StateStore::open(&path);
        assert_eq!(
            reloaded.state().relations.get("child-a"),
            Some(&Relation {
                parent_id: "root-a".into(),
                name: "researcher".into(),
            })
        );
        assert_eq!(
            reloaded.state().relations.get("child-b"),
            Some(&Relation {
                parent_id: "root-b".into(),
                name: "researcher".into(),
            })
        );
        assert_eq!(reloaded.take_watches("child-a", "item-1"), vec!["child-a"]);
        assert_eq!(reloaded.state().watches.len(), 2);

        let extra_edges = vec![("orphan-child".to_string(), "grandchild-b".to_string())];
        let mut descendants = reloaded.purge_subtree("root-b", &extra_edges);
        descendants.sort();
        assert_eq!(descendants, vec!["child-b", "grandchild-b", "orphan-child"]);
        assert!(reloaded.purge_subtree("child-b", &[]).is_empty());

        let mut cycle_desc = reloaded.purge_subtree("cycle-a", &[]);
        cycle_desc.sort();
        assert_eq!(cycle_desc, vec!["cycle-b"]);

        let final_reload = StateStore::open(&path);
        assert!(final_reload.state().relations.contains_key("child-a"));
        assert!(!final_reload.state().relations.contains_key("child-b"));
        assert!(!final_reload.state().relations.contains_key("grandchild-b"));
        assert!(!final_reload.state().relations.contains_key("cycle-a"));
        assert!(!final_reload.state().relations.contains_key("cycle-b"));
        assert!(final_reload.state().watches.is_empty());

        let _ = std::fs::remove_file(&path);
    }
}
