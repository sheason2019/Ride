//! Agent status, token spend, agent listing records and model entries served by
//! the workspace gateway.

use crate::doc::config::{Model, RideConfig};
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    pub parent_id: Option<String>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub cached_spent: Spent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    #[serde(flatten)]
    pub record: AgentRecord,
    #[serde(with = "status_wire")]
    pub status: Status,
    pub seen_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub spent: Spent,
    #[serde(default)]
    pub context: Option<Usage>,
    #[serde(default)]
    pub window: Option<u32>,
}

pub fn status_value(status: &Status) -> serde_json::Value {
    match status {
        Status::Idle => serde_json::json!("idle"),
        Status::Answering => serde_json::json!("answering"),
        Status::Compacting => serde_json::json!("compacting"),
        Status::Interrupted => serde_json::json!("interrupted"),
        Status::Failed(message) => serde_json::json!({ "failed": message }),
    }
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentChange {
    Snapshot(Vec<AgentInfo>),
    Changed(Box<AgentInfo>),
    Removed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub default: bool,
    #[serde(flatten)]
    pub model: Model,
}

impl ModelEntry {
    pub fn list(config: &RideConfig) -> Vec<Self> {
        let default = config.default_model().unwrap_or_default();
        config
            .providers
            .iter()
            .flat_map(|(provider, entry)| {
                entry.models.iter().map(|(name, model)| Self {
                    name: name.clone(),
                    provider: provider.clone(),
                    default: name == default,
                    model: model.clone(),
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAgent {
    pub name: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}
