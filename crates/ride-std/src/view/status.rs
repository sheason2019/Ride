//! Pure agent display models and formatting shared by both gateways.

use crate::ai::Usage;
use crate::workspace::RideConfig;
use crate::workspace::store::model::agents;
use crate::workspace::{Spent, Status};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    #[serde(flatten)]
    pub record: agents::Model,
    pub status: Status,
    pub seen_at: chrono::DateTime<chrono::Utc>,
    /// What the requests that wrote the conversation were counted.
    #[serde(default)]
    pub spent: Spent,
    /// The usage the provider last reported for the context, when it did.
    #[serde(default)]
    pub context: Option<Usage>,
    /// The active model's context window, when the settings name one.
    #[serde(default)]
    pub window: Option<u32>,
}

pub(crate) fn listing_order(
    left: (chrono::DateTime<chrono::Utc>, &str, &str),
    right: (chrono::DateTime<chrono::Utc>, &str, &str),
) -> std::cmp::Ordering {
    right
        .0
        .cmp(&left.0)
        .then_with(|| (left.1, left.2).cmp(&(right.1, right.2)))
}

impl AgentInfo {
    pub fn listing_order(&self, other: &Self) -> std::cmp::Ordering {
        listing_order(
            (self.seen_at, &self.record.name, &self.record.id),
            (other.seen_at, &other.record.name, &other.record.id),
        )
    }

    pub fn description(&self) -> Option<&str> {
        self.record.description.as_deref().filter(|d| !d.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentChange {
    Snapshot(Vec<AgentInfo>),
    Changed(Box<AgentInfo>),
    Removed(String),
}

impl AgentChange {
    pub fn apply(&self, agents: &mut Vec<AgentInfo>) {
        match self {
            Self::Snapshot(all) => apply_list_change(
                agents,
                ListChange::Snapshot(all.clone()),
                |info| &info.record.id,
                AgentInfo::listing_order,
            ),
            Self::Changed(info) => apply_list_change(
                agents,
                ListChange::Changed((**info).clone()),
                |info| &info.record.id,
                AgentInfo::listing_order,
            ),
            Self::Removed(id) => apply_list_change(
                agents,
                ListChange::Removed(id.clone()),
                |info| &info.record.id,
                AgentInfo::listing_order,
            ),
        }
    }
}

pub(crate) enum ListChange<T> {
    Snapshot(Vec<T>),
    Changed(T),
    Removed(String),
}

pub(crate) fn apply_list_change<T: Clone>(
    list: &mut Vec<T>,
    change: ListChange<T>,
    id: impl Fn(&T) -> &str,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
) {
    match change {
        ListChange::Snapshot(all) => {
            *list = all;
            list.sort_by(&order);
        }
        ListChange::Changed(info) => {
            let wanted = id(&info).to_string();
            match list.iter_mut().find(|held| id(held) == wanted) {
                Some(slot) => *slot = info,
                None => list.push(info),
            }
            list.sort_by(&order);
        }
        ListChange::Removed(removed) => list.retain(|held| id(held) != removed),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub default: bool,
    #[serde(flatten)]
    pub model: crate::workspace::config::Model,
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

    pub fn summary(models: &[Self]) -> String {
        let mut names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        match names.len() {
            0 => "no models".to_string(),
            1 => format!("1 model: {}", names[0]),
            n => format!("{n} models: {}", names.join(", ")),
        }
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

/// The listing row a screen reads, from the info the daemon holds.
pub fn agent_view(info: &AgentInfo) -> crate::AgentView {
    let context = info.context.unwrap_or_default();
    let context_tokens = [
        context.input_tokens,
        context.cache_read_tokens,
        context.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .map(u64::from)
    .sum();
    crate::AgentView {
        id: info.record.id.clone(),
        name: info.record.name.clone(),
        model: info.record.model.clone(),
        effort: info.record.effort.clone(),
        description: info.description().map(str::to_string),
        avatar: info.record.avatar.clone(),
        parent_id: info.record.parent_id.clone(),
        state: agent_state(&info.status),
        seen_at: info.seen_at.to_rfc3339(),
        usage: crate::TokenMeter {
            input_tokens: info.spent.input_tokens.unwrap_or(0),
            output_tokens: info.spent.output_tokens.unwrap_or(0),
            cache_read_tokens: info.spent.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: info.spent.cache_write_tokens.unwrap_or(0),
            context_tokens,
            context_window: info.window,
        },
    }
}

/// The state an agent view names, from the run status the daemon holds.
pub fn agent_state(status: &Status) -> crate::AgentState {
    match status {
        Status::Idle => crate::AgentState::Idle,
        Status::Answering => crate::AgentState::Answering,
        Status::Compacting => crate::AgentState::Compacting,
        Status::Interrupted => crate::AgentState::Interrupted,
        Status::Failed(message) => crate::AgentState::Failed(message.clone()),
    }
}

/// The model row a settings screen reads.
pub fn model_view(entry: &ModelEntry) -> crate::ModelView {
    crate::ModelView {
        name: entry.name.clone(),
        provider: entry.provider.clone(),
        id: entry.model.id.clone(),
        default_model: entry.default,
        context_length: entry.model.context_length,
        max_output_tokens: entry.model.max_output_tokens.unwrap_or(0),
        input_modalities: entry
            .model
            .input
            .iter()
            .map(|modality| format!("{modality:?}").to_ascii_lowercase())
            .collect(),
        efforts: entry
            .model
            .effort
            .iter()
            .map(|e| e.name().to_string())
            .collect(),
    }
}
