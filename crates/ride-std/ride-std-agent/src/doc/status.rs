//! The agent row on disk, what its run is doing, and what it has spent.
//!
//! These shapes are the wire as much as the store: the gateway merges
//! `relations.json`'s `parent_id` into the row it serves, so a field that moves
//! here moves in the JSON a screen reads.

use crate::ride::std_provider::types::Usage;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

impl Status {
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }
}

/// What a conversation spent, as the rows count it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

impl Spent {
    pub fn add(&mut self, usage: Usage) {
        fn add(total: &mut Option<u64>, count: Option<u32>) {
            if let Some(count) = count {
                *total = Some(total.unwrap_or(0) + u64::from(count));
            }
        }
        add(&mut self.input_tokens, usage.input_tokens);
        add(&mut self.output_tokens, usage.output_tokens);
        add(&mut self.cache_read_tokens, usage.cache_read_tokens);
        add(&mut self.cache_write_tokens, usage.cache_write_tokens);
    }
}

/// `$RIDE_HOME/agents/<id>/agent.json`, exactly as it is written. There is no
/// `parent_id` here: who a sub-agent belongs to is the workspace's
/// `relations.json`, because that is the file the workspace walks when it
/// lists a tree, and an agent row is only ever about one agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    /// The agent whose `media/` directory this agent's files live in: a
    /// sub-agent shares its owner's, so one picture a conversation names is
    /// one file. Absent on a top-level agent, which owns its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_owner: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subagent: bool,
    #[serde(default)]
    pub cached_spent: Spent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
}

impl AgentRecord {
    /// The id whose `media/` directory this agent's files belong to.
    pub fn media_owner(&self) -> &str {
        self.media_owner.as_deref().unwrap_or(&self.id)
    }
}

/// The lower-case word the wire speaks: `"idle"` or `{"failed": "..."}`. The
/// gateway serves this shape untouched, so it is spelled once, here.
pub fn status_value(status: &Status) -> serde_json::Value {
    match status {
        Status::Idle => serde_json::json!("idle"),
        Status::Answering => serde_json::json!("answering"),
        Status::Compacting => serde_json::json!("compacting"),
        Status::Interrupted => serde_json::json!("interrupted"),
        Status::Failed(message) => serde_json::json!({ "failed": message }),
    }
}

/// One agent as the gateway lists it: the row, how its run stands this moment,
/// what it last said its context was, and whether this instance holds it open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentView {
    /// The row, flattened into the same object: a screen reads `id`, `name` and
    /// `model` at the top level, which is exactly how `agent.json` files them.
    #[serde(flatten)]
    pub meta: AgentRecord,
    #[serde(with = "status_wire")]
    pub status: Status,
    pub seen_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub spent: Spent,
    #[serde(default)]
    pub context: Option<Usage>,
    pub is_open: bool,
}

mod status_wire {
    use super::*;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(status: &Status, s: S) -> Result<S::Ok, S::Error> {
        status_value(status).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Status, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let unknown = || serde::de::Error::custom("unknown agent status");
        match value {
            serde_json::Value::String(name) => match name.as_str() {
                "idle" => Ok(Status::Idle),
                "answering" => Ok(Status::Answering),
                "compacting" => Ok(Status::Compacting),
                "interrupted" => Ok(Status::Interrupted),
                _ => Err(unknown()),
            },
            serde_json::Value::Object(mut fields) => fields
                .remove("failed")
                .and_then(|value| value.as_str().map(str::to_string))
                .map(Status::Failed)
                .ok_or_else(unknown),
            _ => Err(unknown()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> AgentRecord {
        AgentRecord {
            id: "alice".into(),
            name: "Alice".into(),
            model: Some("small".into()),
            effort: None,
            created_at: chrono::Utc::now().fixed_offset(),
            description: None,
            avatar: None,
            media_owner: None,
            subagent: false,
            cached_spent: Spent::default(),
            last_active_at: None,
        }
    }

    /// One flat object: a screen reads `id`, `name` and `status` at the top
    /// level, which is what the gateway serves and what every caller flattens
    /// the row back out of. A `meta` wrapper would break all of them at once.
    #[test]
    fn a_view_serializes_flat() {
        let view = AgentView {
            meta: row(),
            status: Status::Idle,
            seen_at: chrono::Utc::now(),
            spent: Spent::default(),
            context: None,
            is_open: false,
        };
        let frame: serde_json::Value = serde_json::to_value(&view).expect("a view serializes");
        assert_eq!(frame["id"], serde_json::json!("alice"));
        assert_eq!(frame["name"], serde_json::json!("Alice"));
        assert_eq!(frame["status"], serde_json::json!("idle"));
        assert_eq!(frame["is_open"], serde_json::json!(false));
        assert!(
            frame.get("meta").is_none(),
            "the row is not nested under a key: {frame}"
        );

        let read: AgentView = serde_json::from_value(frame).expect("a flat view reads back");
        assert_eq!(read.meta.id, "alice");
        assert_eq!(read.status, Status::Idle);
    }

    /// A failure keeps its message through the same flat shape.
    #[test]
    fn a_failed_status_keeps_its_message() {
        let view = AgentView {
            meta: row(),
            status: Status::Failed("no model".into()),
            seen_at: chrono::Utc::now(),
            spent: Spent::default(),
            context: None,
            is_open: true,
        };
        let frame = serde_json::to_value(&view).expect("a view serializes");
        assert_eq!(frame["status"], serde_json::json!({ "failed": "no model" }));
        let read: AgentView = serde_json::from_value(frame).expect("a failed view reads back");
        assert_eq!(read.status, Status::Failed("no model".into()));
    }
}
