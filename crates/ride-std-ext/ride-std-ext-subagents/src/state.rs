//! Persistent Central-side relationship graph and finish-watch registry stored
//! under `/module/subagents.json`.

use crate::contract::AgentView;
use crate::contract::Status;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub(crate) const SUBAGENT_GROUP: &str = "subagent";
const FINISHED_CAP: usize = 64;

static FINISHED: LazyLock<Mutex<VecDeque<(String, Status)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));
static STATE: LazyLock<Mutex<StateStore>> = LazyLock::new(|| Mutex::new(StateStore::empty()));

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
        let state = match read_state(&path) {
            Ok(state) => state,
            Err(err) => {
                eprintln!(
                    "warning: failed to load subagents state `{}`: {err}",
                    path.display()
                );
                SubagentState::default()
            }
        };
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
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("warning: subagents state create_dir_all failed: {err}");
            return;
        }
        let bytes = match serde_json::to_vec(&self.state) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("warning: subagents state serialize failed: {err}");
                return;
            }
        };
        let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        if let Err(err) = std::fs::write(&temp, &bytes) {
            eprintln!("warning: subagents state temp write failed: {err}");
            return;
        }
        if let Err(err) = std::fs::rename(&temp, path) {
            eprintln!("warning: subagents state rename failed: {err}");
        }
    }
}

fn read_state(path: &Path) -> Result<SubagentState, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SubagentState::default());
        }
        Err(err) => return Err(err.to_string()),
    };
    serde_json::from_str(&raw).map_err(|err| err.to_string())
}

pub(crate) fn init_state(path: impl Into<PathBuf>) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = StateStore::open(path);
}

pub(crate) fn relation_of_view(
    view: &AgentView,
    state: Option<&SubagentState>,
) -> Option<Relation> {
    if view.meta.group.as_deref() != Some(SUBAGENT_GROUP) {
        return None;
    }
    if let Some(rel) = state.and_then(|s| s.relations.get(&view.meta.id)) {
        return Some(rel.clone());
    }
    let raw = view.meta.extra_json.as_deref()?;
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let parent_id = parsed
        .get("parent_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let name = parsed
        .get("subagent_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&view.meta.name)
        .to_string();
    Some(Relation { parent_id, name })
}

pub(crate) fn relation_of(view: &AgentView) -> Option<Relation> {
    let store = STATE.lock().unwrap_or_else(|e| e.into_inner());
    relation_of_view(view, Some(store.state()))
}

pub(crate) fn record_relation(child_id: &str, parent_id: &str, name: &str) {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record_relation(child_id, parent_id, name);
}

pub(crate) fn take_finished(item_id: &str) -> Option<Status> {
    let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
    fin.iter()
        .rposition(|(id, _)| id == item_id)
        .and_then(|pos| fin.remove(pos))
        .map(|(_, status)| status)
}

pub(crate) fn record_finished(item_id: String, status: Status) {
    let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
    if fin.len() >= FINISHED_CAP {
        fin.pop_front();
    }
    fin.push_back((item_id, status));
}

pub(crate) fn add_watch(agent_id: &str, item_id: &str) {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_watch(agent_id, item_id);
}

pub(crate) fn take_watches(agent_id: &str, item_id: &str) -> Vec<String> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_watches(agent_id, item_id)
}

pub(crate) fn purge_subtree(root_id: &str, extra_edges: &[(String, String)]) -> Vec<String> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .purge_subtree(root_id, extra_edges)
}

/// The ending line posted to the parent that assigned the task when a watched
/// task finishes — not to the top-level agent unless that parent is top-level.
pub(crate) fn ended_line(status: &Status, answer: Option<&str>, name: &str) -> String {
    let ending = match status {
        Status::Idle => "finished".to_string(),
        Status::Interrupted => "was interrupted".to_string(),
        Status::Failed(reason) => format!("failed: {reason}"),
        _ => "could not be watched to its end".to_string(),
    };
    let mut line = format!(
        "sub-agent `{name}` task {ending}. What it did is in its history: \
         audit(action:\"history\", agent:\"{name}\"), then audit(action:\"read\", agent:\"{name}\", record:\"<id>\")."
    );
    if let Some(answer) = answer
        && !answer.trim().is_empty()
    {
        line.push_str(&format!("\nIts last answer: {answer}"));
    }
    line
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
