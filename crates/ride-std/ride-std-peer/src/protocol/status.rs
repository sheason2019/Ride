//! Direct projections and extensions over the generated WIT agent/model
//! types (`ride:std-agent/{events,api}`) onto `ride:std-peer/view`.

pub use crate::contract::Status;
use crate::contract::Usage;
pub use crate::contract::{AgentChange, AgentInfo};
pub use crate::contract::{CatalogResponse, PublicModel};
use chrono::{DateTime, Utc};

pub fn listing_order(
    left: (DateTime<Utc>, &str, &str),
    right: (DateTime<Utc>, &str, &str),
) -> std::cmp::Ordering {
    right
        .0
        .cmp(&left.0)
        .then_with(|| (left.1, left.2).cmp(&(right.1, right.2)))
}

fn parsed_seen_at(seen_at: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(seen_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

impl AgentInfo {
    pub fn listing_order(&self, other: &Self) -> std::cmp::Ordering {
        listing_order(
            (
                parsed_seen_at(&self.seen_at),
                &self.meta.name,
                &self.meta.id,
            ),
            (
                parsed_seen_at(&other.seen_at),
                &other.meta.name,
                &other.meta.id,
            ),
        )
    }

    pub fn description(&self) -> Option<&str> {
        self.meta.description.as_deref().filter(|d| !d.is_empty())
    }
}

impl AgentChange {
    pub fn apply(&self, agents: &mut Vec<AgentInfo>) {
        match self {
            Self::Snapshot(all) => {
                *agents = all.clone();
                agents.sort_by(AgentInfo::listing_order);
            }
            Self::Changed(info) => {
                match agents.iter_mut().find(|held| held.meta.id == info.meta.id) {
                    Some(slot) => *slot = info.clone(),
                    None => agents.push(info.clone()),
                }
                agents.sort_by(AgentInfo::listing_order);
            }
            Self::Removed(id) => agents.retain(|held| held.meta.id != *id),
        }
    }
}

pub fn models_summary(models: &[PublicModel]) -> String {
    let mut names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
    names.sort_unstable();
    match names.len() {
        0 => "no models".to_string(),
        1 => format!("1 model: {}", names[0]),
        n => format!("{n} models: {}", names.join(", ")),
    }
}

pub fn agent_state(status: &Status) -> super::AgentState {
    match status {
        Status::Idle => super::AgentState::Idle,
        Status::Answering => super::AgentState::Answering,
        Status::Compacting => super::AgentState::Compacting,
        Status::Interrupted => super::AgentState::Interrupted,
        Status::Failed(message) => super::AgentState::Failed(message.clone()),
    }
}

pub fn agent_view(info: &AgentInfo) -> super::AgentView {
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
    let usage = super::TokenMeter {
        input_tokens: info.spent.input_tokens.unwrap_or(0),
        output_tokens: info.spent.output_tokens.unwrap_or(0),
        cache_read_tokens: info.spent.cache_read_tokens.unwrap_or(0),
        cache_write_tokens: info.spent.cache_write_tokens.unwrap_or(0),
        context_tokens,
        context_window: info.window,
    };
    let state_label = info.status.label().to_string();
    let usage_parts = format_usage_parts(&usage);
    let context_label = format_context_label(&usage);
    let spent_line = usage_parts.join(" ");
    let status_label = match &context_label {
        Some(ctx) if spent_line.is_empty() => ctx.clone(),
        Some(ctx) => format!("{spent_line} · {ctx}"),
        None => spent_line,
    };
    let state = agent_state(&info.status);
    let busy = matches!(
        state,
        super::AgentState::Answering | super::AgentState::Compacting
    );
    let interrupted = matches!(state, super::AgentState::Interrupted);
    let failed = match &state {
        super::AgentState::Failed(msg) => Some(msg.clone()),
        _ => None,
    };
    super::AgentView {
        id: info.meta.id.clone(),
        name: info.meta.name.clone(),
        model: info.meta.model.clone(),
        effort: info.meta.effort.clone(),
        description: info.description().map(str::to_string),
        avatar: info.meta.avatar.clone(),
        state,
        busy,
        interrupted,
        failed,
        usage,
        state_label,
        badges: Vec::new(),
        usage_parts,
        context_label,
        status_label,
    }
}

pub fn model_view(entry: &PublicModel) -> super::ModelView {
    let context_label = entry
        .context_length
        .filter(|&n| n > 0)
        .map(|n| format_token_count(n.into()));
    let input = if entry.vision {
        vec!["text".into(), "image".into()]
    } else {
        vec!["text".into()]
    };
    super::ModelView {
        name: entry.name.clone(),
        provider: entry.provider.clone(),
        id: (!entry.id.is_empty()).then(|| entry.id.clone()),
        default: entry.is_default,
        context_length: entry.context_length,
        max_output_tokens: entry.max_output_tokens,
        input,
        effort: entry
            .efforts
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

fn format_usage_parts(usage: &super::TokenMeter) -> Vec<String> {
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

fn format_context_label(usage: &super::TokenMeter) -> Option<String> {
    (usage.context_tokens > 0).then(|| match usage.context_window.filter(|&w| w > 0) {
        Some(window) => format!(
            "{}/{}",
            format_token_count(usage.context_tokens),
            format_token_count(window.into())
        ),
        None => format_token_count(usage.context_tokens),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Effort;

    #[test]
    fn model_view_and_summary_project_public_model() {
        let vision = PublicModel {
            name: "zeta".into(),
            provider: "p1".into(),
            id: "model-z".into(),
            is_default: true,
            context_length: Some(128_000),
            max_output_tokens: 8192,
            efforts: vec![Effort::Low, Effort::High],
            compact_effort: Some(Effort::Low),
            vision: true,
        };
        let text_only = PublicModel {
            name: "alpha".into(),
            provider: "p2".into(),
            id: String::new(),
            is_default: false,
            context_length: None,
            max_output_tokens: 4096,
            efforts: Vec::new(),
            compact_effort: None,
            vision: false,
        };

        let view_v = model_view(&vision);
        assert_eq!(view_v.id.as_deref(), Some("model-z"));
        assert!(view_v.default);
        assert_eq!(view_v.input, vec!["text", "image"]);
        assert_eq!(view_v.effort, vec!["low", "high"]);
        assert_eq!(view_v.context_label.as_deref(), Some("128k"));

        let view_t = model_view(&text_only);
        assert_eq!(view_t.id, None);
        assert!(!view_t.default);
        assert_eq!(view_t.input, vec!["text"]);
        assert!(view_t.context_label.is_none());

        assert_eq!(models_summary(&[]), "no models");
        assert_eq!(
            models_summary(std::slice::from_ref(&vision)),
            "1 model: zeta"
        );
        assert_eq!(
            models_summary(&[vision, text_only]),
            "2 models: alpha, zeta"
        );
    }
}
