//! Pure agent display models and formatting shared by both gateways.

use crate::config::RideConfig;
use crate::wit::ride::std_provider::types::Usage;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// Where an agent's run stands, as the conversation document keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

/// What an agent's requests were counted, added up: each none where no
/// request reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

impl Spent {
    /// Adds in what one request was counted.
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

/// An agent, kept in `agents/<id>/agent.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    /// How hard the agent asks its model to think; none follows the model's
    /// own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    pub parent_id: Option<String>,
    pub description: Option<String>,
    /// The portrait in the agent's media directory, as an `asset:` handle.
    /// A profile field, not branch-scoped.
    pub avatar: Option<String>,
    /// The spend and last activity the last settled turn left behind. A
    /// listing reads these instead of opening every agent's snapshot.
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

/// The lower-case status vocabulary the HTTP and tool contracts already
/// speak. `Status`'s own serde names are PascalCase, so the persisted
/// `agent.json` and the `/api/agents` view need this boundary.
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

pub enum ListChange<T> {
    Snapshot(Vec<T>),
    Changed(T),
    Removed(String),
}

pub fn apply_list_change<T: Clone>(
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
    pub model: crate::config::Model,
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

/// An agent's listing row, computed: everything a screen draws, with nothing
/// of it left as the caller's own record.
///
/// The rows exist because the view records are generated per binding — the
/// wasm module that binds `ride:std-client/view` generates its own — so the
/// arithmetic (which counts make up a context, which state a status is) and
/// the field mapping are written once here and only *copied* where a module's
/// own record is built. That last copy is the macro's, not a writer's.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRow {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    pub parent_id: Option<String>,
    pub state: RunState,
    pub seen_at: String,
    pub usage: TokenCounts,
}

/// The run state a row names, in the conversation's own vocabulary: a module
/// maps it onto its generated `agent-state` variant, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

/// The tallies a row shows: the provider's counts, plus the context they add
/// up to and the window it sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenCounts {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub context_tokens: u64,
    pub context_window: Option<u32>,
}

/// A model's settings row, computed: the endpoint's name, the model's own, and
/// what it accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    pub name: String,
    pub provider: String,
    pub id: Option<String>,
    pub default_model: bool,
    pub context_length: Option<u32>,
    pub max_output_tokens: u32,
    pub input_modalities: Vec<String>,
    pub efforts: Vec<String>,
}

/// The row for `info`: the counts it spent, the context they add up to, and
/// the state it is in.
pub fn agent_row(info: &AgentInfo) -> AgentRow {
    AgentRow {
        id: info.record.id.clone(),
        name: info.record.name.clone(),
        model: info.record.model.clone(),
        effort: info.record.effort.clone(),
        description: info.description().map(str::to_string),
        avatar: info.record.avatar.clone(),
        parent_id: info.record.parent_id.clone(),
        state: run_state(&info.status),
        seen_at: info.seen_at.to_rfc3339(),
        usage: TokenCounts {
            input_tokens: info.spent.input_tokens.unwrap_or(0),
            output_tokens: info.spent.output_tokens.unwrap_or(0),
            cache_read_tokens: info.spent.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: info.spent.cache_write_tokens.unwrap_or(0),
            context_tokens: context_tokens(info),
            context_window: info.window,
        },
    }
}

/// The tokens a conversation's context holds: what was sent, and what was read
/// from or written to the cache beside it.
pub fn context_tokens(info: &AgentInfo) -> u64 {
    let context = info.context.unwrap_or_else(Usage::empty);
    [
        context.input_tokens,
        context.cache_read_tokens,
        context.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .map(u64::from)
    .sum()
}

/// The state a run status names, as a row names it.
pub fn run_state(status: &Status) -> RunState {
    match status {
        Status::Idle => RunState::Idle,
        Status::Answering => RunState::Answering,
        Status::Compacting => RunState::Compacting,
        Status::Interrupted => RunState::Interrupted,
        Status::Failed(message) => RunState::Failed(message.clone()),
    }
}

/// The row for `entry`: what the endpoint calls the model, what a screen calls
/// it, and what it accepts.
pub fn model_row(entry: &ModelEntry) -> ModelRow {
    ModelRow {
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
    }
}

/// The one spelling of a run state, shared by every screen that draws one.
pub fn state_label(state: &RunState) -> &'static str {
    match state {
        RunState::Idle => "idle",
        RunState::Answering => "answering",
        RunState::Compacting => "compacting",
        RunState::Interrupted => "interrupted",
        RunState::Failed(_) => "failed",
    }
}

/// Whether a run is still in flight.
pub fn is_busy(state: &RunState) -> bool {
    matches!(state, RunState::Answering | RunState::Compacting)
}

/// The one spelling of a token count: thousands and millions, one decimal.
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

/// How a moment reads: the hour for today, the date and hour otherwise.
pub fn time_label(at: &str) -> String {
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

fn count(sign: &str, n: u64) -> Option<String> {
    (n > 0).then(|| format!("{sign}{}", token_count(n)))
}

/// The meter parts a status line shows.
pub fn usage_parts(usage: &TokenCounts) -> Vec<String> {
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

/// Where the context sits in its window, already spelled out.
pub fn context_label(usage: &TokenCounts) -> Option<String> {
    (usage.context_tokens > 0).then(|| match usage.context_window.filter(|&w| w > 0) {
        Some(window) => format!(
            "{}/{}",
            token_count(usage.context_tokens),
            token_count(window.into())
        ),
        None => token_count(usage.context_tokens),
    })
}

/// The full status line: what was spent, then where the context sits.
pub fn status_label(usage: &TokenCounts) -> String {
    let spent = usage_parts(usage).join(" ");
    match context_label(usage) {
        Some(context) if spent.is_empty() => context,
        Some(context) => format!("{spent} · {context}"),
        None => spent,
    }
}

/// The context a model holds, spelled out for a settings screen.
pub fn model_context_label(context_length: Option<u32>) -> Option<String> {
    context_length
        .filter(|&n| n > 0)
        .map(|n| token_count(n.into()))
}

/// The projections from a computed row onto a module's own view records.
///
/// The records are generated per binding — a module binds the view interface
/// for itself, and `ride-std-client` is the one module that binds
/// `ride:std-client/view` today — so the three functions that build them
/// cannot be shared by name. What they do can be: the arithmetic is
/// [`agent_row`]'s and [`model_row`]'s, and all that is left is putting the
/// answers in the fields the calling crate's binding generated. That is what
/// this writes, once, so no module draws one agent its own way.
///
/// The one argument is the calling crate's own root, spelled `crate`: the
/// records this builds (`AgentView`, `AgentState`, `TokenMeter`, `ModelView`)
/// are the ones its bindings generated there.
#[macro_export]
macro_rules! impl_view_projections {
    ($root:ident) => {
        /// The listing row a screen reads, from the info the daemon holds.
        pub fn agent_view(info: &$crate::status::AgentInfo) -> $root::AgentView {
            let row = $crate::status::agent_row(info);
            // Every display string is computed here, once, from the same row
            // the state and the meter came from — no shell re-derives one.
            let state_label = $crate::status::state_label(&row.state).to_string();
            let time_label = $crate::status::time_label(&row.seen_at);
            let usage_parts = $crate::status::usage_parts(&row.usage);
            let context_label = $crate::status::context_label(&row.usage);
            let status_label = $crate::status::status_label(&row.usage);
            $root::AgentView {
                id: row.id,
                name: row.name,
                model: row.model,
                effort: row.effort,
                description: row.description,
                avatar: row.avatar,
                parent_id: row.parent_id,
                state: agent_state(&row.state),
                seen_at: row.seen_at,
                usage: $root::TokenMeter {
                    input_tokens: row.usage.input_tokens,
                    output_tokens: row.usage.output_tokens,
                    cache_read_tokens: row.usage.cache_read_tokens,
                    cache_write_tokens: row.usage.cache_write_tokens,
                    context_tokens: row.usage.context_tokens,
                    context_window: row.usage.context_window,
                },
                state_label,
                time_label,
                usage_parts,
                context_label,
                status_label,
            }
        }

        /// The state an agent view names, from the state a row holds.
        pub fn agent_state(state: &$crate::status::RunState) -> $root::AgentState {
            match state {
                $crate::status::RunState::Idle => $root::AgentState::Idle,
                $crate::status::RunState::Answering => $root::AgentState::Answering,
                $crate::status::RunState::Compacting => $root::AgentState::Compacting,
                $crate::status::RunState::Interrupted => $root::AgentState::Interrupted,
                $crate::status::RunState::Failed(message) => {
                    $root::AgentState::Failed(message.clone())
                }
            }
        }

        /// The model row a settings screen reads.
        pub fn model_view(entry: &$crate::status::ModelEntry) -> $root::ModelView {
            let row = $crate::status::model_row(entry);
            let context_label = $crate::status::model_context_label(row.context_length);
            $root::ModelView {
                name: row.name,
                provider: row.provider,
                id: row.id,
                default_model: row.default_model,
                context_length: row.context_length,
                max_output_tokens: row.max_output_tokens,
                input_modalities: row.input_modalities,
                efforts: row.efforts,
                context_label,
            }
        }
    };
}
