//! Client-side agent/model wire records and direct projections onto the
//! generated `ride:std-client/view` records.

use crate::protocol::config::Model;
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
        matches!(self, Self::Answering | Self::Compacting)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Answering => "answering",
            Self::Compacting => "compacting",
            Self::Interrupted => "interrupted",
            Self::Failed(_) => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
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

mod status_wire {
    use super::Status;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(status: &Status, s: S) -> Result<S::Ok, S::Error> {
        match status {
            Status::Idle => "idle".serialize(s),
            Status::Answering => "answering".serialize(s),
            Status::Compacting => "compacting".serialize(s),
            Status::Interrupted => "interrupted".serialize(s),
            Status::Failed(msg) => serde_json::json!({ "failed": msg }).serialize(s),
        }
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
                .and_then(|v| v.as_str().map(str::to_string))
                .map(Status::Failed)
                .ok_or_else(unknown),
            _ => Err(unknown()),
        }
    }
}

pub fn listing_order(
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
            Self::Snapshot(all) => {
                *agents = all.clone();
                agents.sort_by(AgentInfo::listing_order);
            }
            Self::Changed(info) => {
                match agents
                    .iter_mut()
                    .find(|held| held.record.id == info.record.id)
                {
                    Some(slot) => *slot = (**info).clone(),
                    None => agents.push((**info).clone()),
                }
                agents.sort_by(AgentInfo::listing_order);
            }
            Self::Removed(id) => agents.retain(|held| held.record.id != *id),
        }
    }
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

pub fn agent_state(status: &Status) -> crate::AgentState {
    match status {
        Status::Idle => crate::AgentState::Idle,
        Status::Answering => crate::AgentState::Answering,
        Status::Compacting => crate::AgentState::Compacting,
        Status::Interrupted => crate::AgentState::Interrupted,
        Status::Failed(message) => crate::AgentState::Failed(message.clone()),
    }
}

pub fn agent_view(info: &AgentInfo) -> crate::AgentView {
    let context = info.context.unwrap_or_else(Usage::empty);
    let context_tokens: u64 = [
        context.input_tokens,
        context.cache_read_tokens,
        context.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .map(u64::from)
    .sum();
    let usage = crate::TokenMeter {
        input_tokens: info.spent.input_tokens.unwrap_or(0),
        output_tokens: info.spent.output_tokens.unwrap_or(0),
        cache_read_tokens: info.spent.cache_read_tokens.unwrap_or(0),
        cache_write_tokens: info.spent.cache_write_tokens.unwrap_or(0),
        context_tokens,
        context_window: info.window,
    };
    let seen_at = info.seen_at.to_rfc3339();
    let state_label = info.status.label().to_string();
    let time_label = format_time_label(&seen_at);
    let usage_parts = format_usage_parts(&usage);
    let context_label = format_context_label(&usage);
    let spent_line = usage_parts.join(" ");
    let status_label = match &context_label {
        Some(ctx) if spent_line.is_empty() => ctx.clone(),
        Some(ctx) => format!("{spent_line} · {ctx}"),
        None => spent_line,
    };
    crate::AgentView {
        id: info.record.id.clone(),
        name: info.record.name.clone(),
        model: info.record.model.clone(),
        effort: info.record.effort.clone(),
        description: info.description().map(str::to_string),
        avatar: info.record.avatar.clone(),
        parent_id: info.record.parent_id.clone(),
        state: agent_state(&info.status),
        seen_at,
        usage,
        state_label,
        time_label,
        usage_parts,
        context_label,
        status_label,
    }
}

pub fn model_view(entry: &ModelEntry) -> crate::ModelView {
    let context_label = entry
        .model
        .context_length
        .filter(|&n| n > 0)
        .map(|n| format_token_count(n.into()));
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
            .map(|effort| effort.name().to_string())
            .collect(),
        context_label,
    }
}

fn format_token_count(n: u64) -> String {
    let (unit, suffix) = match n {
        1_000_000.. => (1_000_000, "M"),
        1000.. => (1000, "k"),
        _ => return n.to_string(),
    };
    match (n % unit) / (unit / 10) {
        0 => format!("{}{suffix}", n / unit),
        frac => format!("{}.{frac}{suffix}", n / unit),
    }
}

fn format_time_label(at: &str) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(at) else {
        return String::new();
    };
    let at = at.with_timezone(&chrono::Utc);
    if at.date_naive() == chrono::Utc::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%m-%d %H:%M").to_string()
    }
}

fn format_usage_parts(usage: &crate::TokenMeter) -> Vec<String> {
    let count = |sign: &str, n: u64| (n > 0).then(|| format!("{sign}{}", format_token_count(n)));
    let mut parts: Vec<String> = [
        count("↑", usage.input_tokens),
        count("↓", usage.output_tokens),
        count("R", usage.cache_read_tokens),
    ]
    .into_iter()
    .flatten()
    .collect();
    let prompt = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
    if usage.cache_read_tokens > 0 && prompt > 0 {
        parts.push(format!(
            "CH{:.1}%",
            usage.cache_read_tokens as f64 * 100.0 / prompt as f64
        ));
    }
    parts
}

fn format_context_label(usage: &crate::TokenMeter) -> Option<String> {
    (usage.context_tokens > 0).then(|| match usage.context_window.filter(|&w| w > 0) {
        Some(window) => format!(
            "{}/{}",
            format_token_count(usage.context_tokens),
            format_token_count(window.into())
        ),
        None => format_token_count(usage.context_tokens),
    })
}
