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
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub failed: Option<String>,
    #[serde(default)]
    pub interrupted: bool,
    #[serde(default)]
    pub usage_parts: Vec<String>,
    #[serde(default)]
    pub context_label: Option<String>,
    #[serde(default)]
    pub status_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ContextUsage {
    pub usage: Usage,
    pub window: Option<u32>,
}

pub(crate) struct RunState {
    pub status: Status,
    pub busy: bool,
    pub failed: Option<String>,
    pub interrupted: bool,
    pub seen_at: chrono::DateTime<chrono::Utc>,
    pub usage_parts: Vec<String>,
    pub context_label: Option<String>,
    pub status_label: String,
}

pub(crate) fn run_state(
    status: Status,
    spent: &Spent,
    context: Option<ContextUsage>,
    last_active: Option<chrono::DateTime<chrono::Utc>>,
    created_at: chrono::DateTime<chrono::FixedOffset>,
) -> RunState {
    RunState {
        busy: status.is_busy(),
        failed: match &status {
            Status::Failed(message) => Some(message.clone()),
            _ => None,
        },
        interrupted: matches!(status, Status::Interrupted),
        seen_at: last_active.unwrap_or_else(|| created_at.with_timezone(&chrono::Utc)),
        usage_parts: usage_parts(spent),
        context_label: context_label_of(context),
        status_label: status_label_of(spent, context),
        status,
    }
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

    pub fn state_label(&self) -> &'static str {
        state_label(&self.status)
    }
}

pub fn state_label(status: &Status) -> &'static str {
    match status {
        Status::Idle => "idle",
        Status::Answering => "answering",
        Status::Compacting => "compacting",
        Status::Interrupted => "interrupted",
        Status::Failed(_) => "failed",
    }
}

pub fn time_label(at: chrono::DateTime<chrono::Utc>) -> String {
    if at.date_naive() == chrono::Utc::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%m-%d %H:%M").to_string()
    }
}

pub(crate) fn usage_parts(spent: &Spent) -> Vec<String> {
    let count = |sign: &str, n: Option<u64>| n.map(|n| format!("{sign}{}", token_count(n)));
    let mut parts: Vec<String> = [
        count("↑", spent.input_tokens),
        count("↓", spent.output_tokens),
        count("R", spent.cache_read_tokens),
    ]
    .into_iter()
    .flatten()
    .collect();
    let prompt: u64 = [
        spent.input_tokens,
        spent.cache_read_tokens,
        spent.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .sum();
    if let Some(read) = spent.cache_read_tokens
        && prompt > 0
    {
        parts.push(format!("CH{:.1}%", read as f64 * 100.0 / prompt as f64));
    }
    parts
}

pub(crate) fn context_label_of(context: Option<ContextUsage>) -> Option<String> {
    let context = context?;
    let usage = context.usage;
    let used: u64 = [
        usage.input_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .map(u64::from)
    .sum();
    Some(match context.window.filter(|&window| window > 0) {
        Some(window) => format!("{}/{}", token_count(used), token_count(window.into())),
        None => token_count(used),
    })
}

pub(crate) fn status_label_of(spent: &Spent, context: Option<ContextUsage>) -> String {
    let spent = usage_parts(spent).join(" ");
    match context_label_of(context) {
        Some(context) if spent.is_empty() => context,
        Some(context) => format!("{spent} · {context}"),
        None => spent,
    }
}

pub fn token_count(n: u64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usage_shows_what_was_reported_and_the_cache_hit_rate() {
        let reported = Spent {
            input_tokens: Some(1_200),
            output_tokens: Some(800),
            cache_read_tokens: Some(30_000),
            cache_write_tokens: None,
        };
        assert_eq!(usage_parts(&reported).join(" "), "↑1.2k ↓800 R30k CH96.2%");
        let unreported = Spent {
            input_tokens: Some(1_200),
            ..Spent::default()
        };
        assert_eq!(usage_parts(&unreported).join(" "), "↑1.2k");
        assert_eq!(usage_parts(&Spent::default()).join(" "), "");
    }

    #[test]
    fn the_context_is_the_prompt_last_reported_against_the_window() {
        assert_eq!(context_label_of(None), None);
        let usage = Usage {
            input_tokens: Some(2_000),
            output_tokens: Some(1_000),
            cache_read_tokens: Some(47_000),
            cache_write_tokens: Some(1_000),
        };
        let context = ContextUsage {
            usage,
            window: Some(200_000),
        };
        assert_eq!(context_label_of(Some(context)).as_deref(), Some("50k/200k"));
        assert_eq!(
            status_label_of(&Spent::default(), Some(context)),
            "50k/200k"
        );
        let spent = Spent {
            input_tokens: Some(1_200),
            ..Spent::default()
        };
        assert_eq!(status_label_of(&spent, Some(context)), "↑1.2k · 50k/200k");
        let no_window = ContextUsage {
            usage,
            window: None,
        };
        assert_eq!(context_label_of(Some(no_window)).as_deref(), Some("50k"));
    }

    #[test]
    fn a_token_count_uses_k_and_m() {
        assert_eq!(token_count(384), "384");
        assert_eq!(token_count(1000), "1k");
        assert_eq!(token_count(31_200), "31.2k");
        assert_eq!(token_count(1_000_000), "1M");
        assert_eq!(token_count(1_560_000), "1.5M");
        assert_eq!(token_count(3_200_000), "3.2M");
    }
}
