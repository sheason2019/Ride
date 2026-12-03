//! Agent status, token spend, the listing records served by the gateway, and
//! the model entries its config resolves to.
//!
//! The row itself is `ride-std-agent`'s; what is here is the shape the HTTP
//! contract speaks. `parent_id` is filled from `relations.json` and `window`
//! from this instance's config, because those two are the workspace's facts —
//! an agent knows neither.

use crate::doc::config::RideConfig;
use crate::ride::std_provider::types::Usage;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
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

/// One agent's row, exactly as `/api/agents` serves it. Every field the agent
/// module writes is here verbatim; `parent_id` is the one this instance adds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub cached_spent: Spent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
}

/// One agent as the listing serves it: the row the agent module wrote, the two
/// facts this instance adds (`parent_id`, `window`), and how the run stands.
///
/// It is built by flattening what `ride-std::agent::api` answered, so there is
/// no second struct to keep in step with the row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename = "AgentInfo")]
pub struct AgentInfo {
    #[serde(flatten)]
    pub record: AgentRecord,
    #[serde(flatten)]
    pub live: Live,
}

/// What a listing reads about a run, beside the row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Live {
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
        Status::Idle => "idle".into(),
        Status::Answering => "answering".into(),
        Status::Compacting => "compacting".into(),
        Status::Interrupted => "interrupted".into(),
        Status::Failed(message) => serde_json::json!({ "failed": message }),
    }
}

/// The status word as the wire spells it: `"idle"`, or `{"failed": "..."}`.
impl<'de> Deserialize<'de> for Status {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        serde_json::from_value::<StatusWire>(value)
            .map(StatusWire::into)
            .map_err(|err| serde::de::Error::custom(err.to_string()))
    }
}

/// The wire's own spelling of a status: an untagged enum, so one decoder reads
/// both the word and the object a failure is written as.
#[derive(Deserialize)]
#[serde(untagged)]
enum StatusWire {
    Word(String),
    Failure { failed: String },
}

impl From<StatusWire> for Status {
    fn from(wire: StatusWire) -> Self {
        match wire {
            StatusWire::Word(word) => match word.as_str() {
                "answering" => Status::Answering,
                "compacting" => Status::Compacting,
                "interrupted" => Status::Interrupted,
                _ => Status::Idle,
            },
            StatusWire::Failure { failed } => Status::Failed(failed),
        }
    }
}

impl Serialize for Status {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        status_value(self).serialize(s)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentChange {
    Snapshot(Vec<AgentInfo>),
    Changed(Box<AgentInfo>),
    Removed(String),
}

/// One model a config serves, as `/api/models` and the websocket list it: the
/// name it is called by, the provider that serves it, whether it is the default,
/// and its own entry verbatim.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub default: bool,
    #[serde(flatten)]
    pub model: serde_json::Value,
}

impl ModelEntry {
    pub fn list(config: &RideConfig) -> Vec<Self> {
        let default = config.default_model().unwrap_or_default();
        config
            .providers
            .iter()
            .flat_map(|(provider, entry)| {
                entry
                    .get("models")
                    .and_then(serde_json::Value::as_object)
                    .into_iter()
                    .flatten()
                    .map(move |(name, model)| (provider, name, model))
            })
            .map(|(provider, name, model)| Self {
                name: name.clone(),
                provider: provider.clone(),
                default: name == default,
                model: model.clone(),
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
