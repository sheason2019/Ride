//! An ordinary agent's self: the persona it writes for itself and the
//! long-term memory tree it keeps. Both live in the agent's conversation
//! document, so a rewind drops what a discarded answer wrote and a fork
//! carries only the state its new conversation can reach.
//!
//! Both are read and written through the agent's resident runtime, the one
//! holder of that document. A self-state write used to open a second
//! document of its own and append to the updates log, which the runtime
//! never imported — its next snapshot folded the log away and took the write
//! with it. One document, held by one runtime, keeps the write where every
//! persist, rewind and fork looks.

use super::Ride;
use crate::agent_runtime::AgentRuntime;
use crate::error::RideError;
use crate::store::{AGENT, model::agents};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use uuid::Uuid;

/// The longest persona an agent may write; it is counted in Unicode
/// characters, and what is injected every turn stays bounded.
pub(crate) const PERSONA_CHARS: usize = 4000;

/// A memory tree's bounds. A dir carries a summary, a log carries the event
/// itself; both are counted in Unicode characters.
pub(crate) const MEMORY_NAME_CHARS: usize = 120;
pub(crate) const MEMORY_SUMMARY_CHARS: usize = 2000;
pub(crate) const MEMORY_LOG_CHARS: usize = 4000;

pub(crate) const MEMORY_DIR: &str = "dir";
pub(crate) const MEMORY_LOG: &str = "log";

/// What an ordinary agent's self is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSelf {
    pub agent_id: String,
    pub name: String,
    /// The public work description shown beside the agent's name.
    #[serde(default)]
    pub description: Option<String>,
    /// The portrait in this agent's media directory, as an `asset:` handle.
    /// A profile field, not part of the branch-scoped self state.
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub persona: Option<PersonaState>,
    /// Every reachable dir and log. `parent_id` makes the shape a tree; a
    /// top-level dir has none, and every log has a dir above it.
    #[serde(default)]
    pub memory: Vec<MemoryNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonaState {
    pub text: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryNode {
    pub id: String,
    pub parent_id: Option<String>,
    /// `dir` or `log`.
    pub kind: String,
    pub name: String,
    /// A dir's summary, or a log's body.
    pub text: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The path of `node`, slash-joined from the root. Names are unique among
/// siblings, so a path names one node.
pub(crate) fn memory_path(nodes: &[MemoryNode], node: &MemoryNode) -> String {
    let mut names = vec![node.name.clone()];
    let mut parent = node.parent_id.as_deref();
    while let Some(parent_id) = parent {
        let Some(dir) = nodes.iter().find(|candidate| candidate.id == parent_id) else {
            break;
        };
        names.push(dir.name.clone());
        parent = dir.parent_id.as_deref();
    }
    names.reverse();
    format!("/{}", names.join("/"))
}

/// The node at `path`, or none when a segment does not name a child of the
/// previous one. Leading and trailing slashes are ignored.
pub(crate) fn memory_find<'a>(nodes: &'a [MemoryNode], path: &str) -> Option<&'a MemoryNode> {
    let mut current: Option<&'a MemoryNode> = None;
    for segment in path
        .split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
    {
        let parent = current.map(|node| node.id.as_str());
        current = Some(nodes.iter().find(|candidate| {
            candidate.parent_id.as_deref() == parent && candidate.name.eq_ignore_ascii_case(segment)
        })?);
    }
    current
}

/// The direct children of `parent`, dirs first and then logs. Dirs are sorted
/// by name; logs by when they last changed.
pub(crate) fn memory_children<'a>(
    nodes: &'a [MemoryNode],
    parent: Option<&str>,
) -> Vec<&'a MemoryNode> {
    let mut children: Vec<&MemoryNode> = nodes
        .iter()
        .filter(|candidate| candidate.parent_id.as_deref() == parent)
        .collect();
    children.sort_by(|a, b| {
        if a.kind != b.kind {
            return if a.kind == MEMORY_DIR {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        if a.kind == MEMORY_DIR {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        } else {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.name.cmp(&b.name))
        }
    });
    children
}

/// The memory nodes as a tree is drawn: each level's children in the order
/// [`memory_children`] gives them, depth first, and only what a root can
/// reach — an orphan is not a memory the tree can show.
pub fn memory_tree(nodes: &[MemoryNode]) -> Vec<MemoryNode> {
    fn walk(nodes: &[MemoryNode], parent: Option<&str>, out: &mut Vec<MemoryNode>) {
        for child in memory_children(nodes, parent) {
            out.push(child.clone());
            walk(nodes, Some(child.id.as_str()), out);
        }
    }
    let mut out = Vec::new();
    walk(nodes, None, &mut out);
    out
}

/// The path split into its segments, without the empty ones a leading,
/// trailing or doubled slash leaves.
fn memory_segments(path: &str) -> Vec<&str> {
    path.split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// The dir `parent` names, made where it is not there yet: a path like
/// `/项目/Ride/排查` brings its own headings into being, so a log never
/// waits on someone having made a dir in advance. Answers the dir's id, and
/// the dirs it had to make, so a caller can write them down.
fn memory_parent_making(
    nodes: &[MemoryNode],
    kind: &str,
    parent: Option<&str>,
) -> Result<(Option<String>, Vec<MemoryNode>), RideError> {
    let path = parent
        .map(str::trim)
        .filter(|path| !path.is_empty() && *path != "/");
    let Some(path) = path else {
        return if kind == MEMORY_DIR {
            Ok((None, Vec::new()))
        } else {
            Err(RideError::Usage {
                usage: "a log needs a parent dir".into(),
            })
        };
    };
    if let Some(dir) = memory_find(nodes, path) {
        if dir.kind != MEMORY_DIR {
            return Err(RideError::Usage {
                usage: format!("`{path}` is not a dir"),
            });
        }
        return Ok((Some(dir.id.clone()), Vec::new()));
    }
    // The path names dirs that are not there: each segment becomes one, in
    // order, under the one before it.
    let mut made: Vec<MemoryNode> = Vec::new();
    let mut parent_id: Option<String> = None;
    let mut known: Vec<MemoryNode> = nodes.to_vec();
    for segment in memory_segments(path) {
        let found = known
            .iter()
            .find(|node| node.parent_id == parent_id && node.name.eq_ignore_ascii_case(segment))
            .map(|node| node.id.clone());
        let id = match found {
            Some(id) => id,
            None => {
                let node = MemoryNode {
                    id: Uuid::new_v4().to_string(),
                    parent_id: parent_id.clone(),
                    kind: MEMORY_DIR.to_string(),
                    name: memory_name(segment)?,
                    text: String::new(),
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                };
                known.push(node.clone());
                made.push(node.clone());
                node.id
            }
        };
        parent_id = Some(id);
    }
    Ok((parent_id, made))
}

fn memory_name(value: &str) -> Result<String, RideError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(RideError::Usage {
            usage: "a memory name cannot be empty".into(),
        });
    }
    if value.chars().count() > MEMORY_NAME_CHARS {
        return Err(RideError::Usage {
            usage: format!("a memory name must be at most {MEMORY_NAME_CHARS} characters"),
        });
    }
    if value.contains('/') || value.chars().any(char::is_control) {
        return Err(RideError::Usage {
            usage: "a memory name cannot contain `/` or control characters".into(),
        });
    }
    Ok(value.to_string())
}

fn memory_text(value: &str, kind: &str) -> Result<String, RideError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(RideError::Usage {
            usage: "a memory node needs text".into(),
        });
    }
    let max = if kind == MEMORY_DIR {
        MEMORY_SUMMARY_CHARS
    } else {
        MEMORY_LOG_CHARS
    };
    if value.chars().count() > max {
        return Err(RideError::Usage {
            usage: format!("a {kind} must be at most {max} characters"),
        });
    }
    Ok(value.to_string())
}

impl Ride {
    /// The self of ordinary, top-level agent `id`; a Narrator or a sub-agent
    /// has none. Read from the runtime's document — the one document the
    /// self is written through — so what a write left is what this reads.
    pub async fn agent_self(&self, id: &str) -> Result<AgentSelf, RideError> {
        let record = self.self_agent(id).await?;
        let runtime = self.agent(&record.id).await?;
        Ok(Self::self_of(&runtime, &record))
    }

    /// The self as the runtime's document holds it. One document for reading
    /// and writing keeps the two from disagreeing about what the agent keeps.
    fn self_of(runtime: &AgentRuntime, record: &agents::Model) -> AgentSelf {
        let history = runtime.history();
        AgentSelf {
            agent_id: record.id.clone(),
            name: record.name.clone(),
            description: record.description.clone(),
            avatar: record.avatar.clone(),
            persona: history.persona(),
            memory: memory_tree(&history.memory()),
        }
    }

    /// Sets the portrait shown for ordinary agent `id`. It is an `asset:`
    /// handle under the agent's own media directory; a profile field, so it
    /// does not follow a rewind.
    pub async fn set_avatar(&self, id: &str, avatar: &str) -> Result<String, RideError> {
        let record = self.self_agent(id).await?;
        let avatar = avatar.trim();
        let Some(relative) = avatar.strip_prefix("asset:") else {
            return Err(RideError::Usage {
                usage: "an avatar must be an `asset:<path>` handle".into(),
            });
        };
        if relative.trim().is_empty() {
            return Err(RideError::Usage {
                usage: "an avatar needs a path".into(),
            });
        }
        let owner = self.media_owner(id).await?;
        let path = self.media_path(&owner, relative).await?;
        tokio::fs::metadata(&path)
            .await
            .map_err(|err| RideError::Usage {
                usage: format!("{avatar}: {err}"),
            })?;
        let home = self.agent_home(&record.id).await?;
        self.store
            .modify(&home.join(AGENT), |record: &mut agents::Model| {
                record.avatar = Some(avatar.to_string());
                Ok(())
            })
            .await?
            .ok_or_else(|| RideError::UnknownAgent { id: id.to_string() })?;
        let _ = self.changes.send(id.to_string());
        Ok(avatar.to_string())
    }

    /// Writes a complete persona as the current self-design.
    pub async fn set_persona(&self, id: &str, text: &str) -> Result<PersonaState, RideError> {
        self.self_agent(id).await?;
        let text = clean(text, "persona")?;
        if text.chars().count() > PERSONA_CHARS {
            return Err(RideError::Usage {
                usage: format!("persona must be at most {PERSONA_CHARS} characters"),
            });
        }
        let state = PersonaState {
            text,
            updated_at: Utc::now(),
        };
        // Nothing is broadcast: a listing reads the agent's row and what its
        // run is doing, and a persona is neither. A subscription on the
        // document is what hears of this one, and the screen that shows a
        // persona is the one holding that document.
        self.agent(id).await?.history().set_persona(&state).await?;
        Ok(state)
    }

    /// Writes or updates a log or a dir. `node` names an existing node by path
    /// when updating; otherwise a new node is created under `parent`: the root
    /// for a dir, a dir for a log. A node's parent only changes through
    /// `move_memory`, so a tree cannot be rearranged by accident.
    pub async fn write_memory(
        &self,
        id: &str,
        kind: &str,
        node: Option<&str>,
        parent: Option<&str>,
        name: Option<&str>,
        text: Option<&str>,
    ) -> Result<MemoryNode, RideError> {
        let record = self.self_agent(id).await?;
        if kind != MEMORY_DIR && kind != MEMORY_LOG {
            return Err(RideError::Usage {
                usage: format!("unknown memory kind `{kind}`"),
            });
        }
        if node
            .map(str::trim)
            .filter(|node| !node.is_empty())
            .is_some()
            && parent
                .map(str::trim)
                .filter(|parent| !parent.is_empty())
                .is_some()
        {
            return Err(RideError::Usage {
                usage: "use `move` to change a node's parent".into(),
            });
        }
        // Read and write through one runtime, so what this goes on from is
        // the document the write joins — never a second copy of it.
        let runtime = self.agent(&record.id).await?;
        let nodes = Self::self_of(&runtime, &record).memory;
        let existing = node
            .map(str::trim)
            .filter(|node| !node.is_empty())
            .map(|path| {
                memory_find(&nodes, path).ok_or_else(|| RideError::Usage {
                    usage: format!("no reachable memory node at `{path}`"),
                })
            })
            .transpose()?;
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        let text = text.map(str::trim).filter(|text| !text.is_empty());
        if let Some(existing) = existing {
            if existing.kind != kind {
                return Err(RideError::Usage {
                    usage: format!(
                        "`{}` is a {}, not a {kind}",
                        memory_path(&nodes, existing),
                        existing.kind
                    ),
                });
            }
            if name.is_none() && text.is_none() {
                return Err(RideError::Usage {
                    usage: "nothing to update".into(),
                });
            }
        }
        let (node_id, parent_id, created_at) = match existing {
            Some(existing) => (
                existing.id.clone(),
                existing.parent_id.clone(),
                existing.created_at.to_owned(),
            ),
            None => {
                let (parent_id, made) = memory_parent_making(&nodes, kind, parent)?;
                // The headings this log brings with it are written first, so
                // the node lands under a dir that is really there.
                for dir in &made {
                    runtime.history().put_memory(dir).await?;
                }
                (Uuid::new_v4().to_string(), parent_id, Utc::now())
            }
        };
        let name = match name {
            Some(name) => memory_name(name)?,
            None => match existing {
                Some(existing) => existing.name.clone(),
                None => {
                    return Err(RideError::Usage {
                        usage: "a new memory node needs a name".into(),
                    });
                }
            },
        };
        let text = match text {
            Some(text) => memory_text(text, kind)?,
            None => match existing {
                Some(existing) => existing.text.clone(),
                None => {
                    return Err(RideError::Usage {
                        usage: "a new memory node needs text".into(),
                    });
                }
            },
        };
        if nodes.iter().any(|candidate| {
            candidate.id != node_id
                && candidate.parent_id == parent_id
                && candidate.name.eq_ignore_ascii_case(&name)
        }) {
            return Err(RideError::Usage {
                usage: format!("a {kind} named `{name}` already exists here"),
            });
        }
        let at = Utc::now();
        let node = MemoryNode {
            id: node_id,
            parent_id,
            kind: kind.to_string(),
            name,
            text,
            created_at,
            updated_at: at,
        };
        // A listing reads no memory: the tree is the document's, and what
        // hears of it is a subscription on the document itself.
        runtime.history().put_memory(&node).await?;
        Ok(node)
    }

    /// Moves a dir or log under `parent`, or to the root when `parent` names
    /// no dir. Only dirs may sit at the root; a dir cannot move inside itself.
    pub async fn move_memory(
        &self,
        id: &str,
        node: &str,
        parent: Option<&str>,
    ) -> Result<MemoryNode, RideError> {
        let record = self.self_agent(id).await?;
        // Read and write through one runtime, so what this goes on from is
        // the document the write joins — never a second copy of it.
        let runtime = self.agent(&record.id).await?;
        let nodes = Self::self_of(&runtime, &record).memory;
        let node = memory_find(&nodes, node).ok_or_else(|| RideError::Usage {
            usage: format!("no reachable memory node at `{node}`"),
        })?;
        let target = match parent
            .map(str::trim)
            .filter(|parent| !parent.is_empty() && *parent != "/")
        {
            None => {
                if node.kind != MEMORY_DIR {
                    return Err(RideError::Usage {
                        usage: "only a dir can sit at the root".into(),
                    });
                }
                None
            }
            Some(path) => {
                let target = memory_find(&nodes, path).ok_or_else(|| RideError::Usage {
                    usage: format!("no reachable memory dir at `{path}`"),
                })?;
                if target.kind != MEMORY_DIR {
                    return Err(RideError::Usage {
                        usage: format!("`{path}` is not a dir"),
                    });
                }
                let mut cursor = Some(target.id.clone());
                while let Some(cursor_id) = cursor {
                    if cursor_id == node.id {
                        return Err(RideError::Usage {
                            usage: "a dir cannot move into itself or its descendants".into(),
                        });
                    }
                    cursor = nodes
                        .iter()
                        .find(|candidate| candidate.id == cursor_id)
                        .and_then(|candidate| candidate.parent_id.clone());
                }
                Some(target.id.clone())
            }
        };
        if nodes.iter().any(|candidate| {
            candidate.id != node.id
                && candidate.parent_id == target
                && candidate.name.eq_ignore_ascii_case(&node.name)
        }) {
            return Err(RideError::Usage {
                usage: format!("a {} named `{}` already exists here", node.kind, node.name),
            });
        }
        let moved = MemoryNode {
            parent_id: target,
            updated_at: Utc::now(),
            ..node.clone()
        };
        runtime.history().put_memory(&moved).await?;
        Ok(moved)
    }

    /// Removes a log, or a dir that has no children.
    pub async fn forget_memory(&self, id: &str, node: &str) -> Result<(), RideError> {
        let record = self.self_agent(id).await?;
        // Read and write through one runtime, so what this goes on from is
        // the document the write joins — never a second copy of it.
        let runtime = self.agent(&record.id).await?;
        let nodes = Self::self_of(&runtime, &record).memory;
        let node = memory_find(&nodes, node).ok_or_else(|| RideError::Usage {
            usage: format!("no reachable memory node at `{node}`"),
        })?;
        if node.kind == MEMORY_DIR
            && nodes
                .iter()
                .any(|candidate| candidate.parent_id.as_deref() == Some(node.id.as_str()))
        {
            return Err(RideError::Usage {
                usage: "a dir must be empty before it can be forgotten".into(),
            });
        }
        runtime.history().remove_memory(&node.id).await?;
        Ok(())
    }

    async fn self_agent(&self, id: &str) -> Result<agents::Model, RideError> {
        let record = self.agent_record(id).await?;
        if !record.is_agent() || record.parent_id.is_some() {
            return Err(RideError::Usage {
                usage: "self state belongs to a top-level, ordinary agent".into(),
            });
        }
        Ok(record)
    }
}

fn clean(value: &str, name: &str) -> Result<String, RideError> {
    let value = value.trim();
    if value.is_empty() {
        Err(RideError::Usage {
            usage: format!("{name} cannot be empty"),
        })
    } else {
        Ok(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, parent: Option<&str>, kind: &str, name: &str, minute: i64) -> MemoryNode {
        let at = DateTime::<Utc>::from_timestamp(minute * 60, 0).unwrap();
        MemoryNode {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            kind: kind.into(),
            name: name.into(),
            text: String::new(),
            created_at: at,
            updated_at: at,
        }
    }

    #[test]
    fn a_path_brings_the_dirs_above_it_into_being() {
        // Writing a log under a path nobody made yet is one call: the dirs
        // the path names are made on the way down, so a memory is written
        // down when it is thought of rather than after a second call that
        // only says where it goes.
        let (parent, made) =
            memory_parent_making(&[], MEMORY_LOG, Some("/项目/Ride/排查")).unwrap();
        let names: Vec<&str> = made.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["项目", "Ride", "排查"]);
        assert!(made.iter().all(|node| node.kind == MEMORY_DIR));
        // Each one hangs under the one before it.
        assert_eq!(made[0].parent_id, None);
        assert_eq!(made[1].parent_id.as_deref(), Some(made[0].id.as_str()));
        assert_eq!(made[2].parent_id.as_deref(), Some(made[1].id.as_str()));
        assert_eq!(parent.as_deref(), Some(made[2].id.as_str()));
    }

    #[test]
    fn a_path_whose_dirs_are_there_makes_nothing() {
        let nodes = vec![
            node("dir", None, "dir", "项目", 1),
            node("sub", Some("dir"), "dir", "Ride", 2),
        ];
        let (parent, made) = memory_parent_making(&nodes, MEMORY_LOG, Some("/项目/Ride")).unwrap();
        assert!(made.is_empty(), "a dir that is there is not made again");
        assert_eq!(parent.as_deref(), Some("sub"));
    }

    #[test]
    fn a_tree_is_depth_first_dirs_before_logs_and_drops_orphans() {
        let nodes = vec![
            node("log-new", Some("dir"), "log", "new", 3),
            node("log-old", Some("dir"), "log", "old", 1),
            node("dir", None, "dir", "Projects", 1),
            node("root-log", None, "log", "root", 2),
            node("orphan", Some("missing"), "log", "lost", 4),
        ];
        let tree = memory_tree(&nodes);
        let ids: Vec<&str> = tree.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, ["dir", "log-new", "log-old", "root-log"]);
    }
}
