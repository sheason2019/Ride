//! How a client's numbers and states read, and what a media reference names.
//!
//! Every function here is a pure formatting rule the three shells share: a
//! screen that spelled the token counts out itself would drift from the other
//! two, and the drift would look like a bug in the number rather than in the
//! spelling. `MAX_MEDIA_BYTES` and `image_type` are here for the same reason —
//! a shell deciding what it may attach is a rule, not a rendering.

use super::KernelClient;
use crate::view::{AgentState, AgentView};

/// Maximum byte size accepted for a single attached media file (20 MiB).
pub const MAX_MEDIA_BYTES: usize = 20 * 1024 * 1024;

/// Detects the MIME type of an image from its leading magic bytes.
pub fn image_type(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

pub fn state_label(state: &AgentState) -> &'static str {
    match state {
        AgentState::Idle => "idle",
        AgentState::Answering => "answering",
        AgentState::Compacting => "compacting",
        AgentState::Interrupted => "interrupted",
        AgentState::Failed(_) => "failed",
    }
}

/// Whether a state is a run in flight.
pub fn is_busy(state: &AgentState) -> bool {
    matches!(state, AgentState::Answering | AgentState::Compacting)
}

impl AgentView {
    pub fn is_busy(&self) -> bool {
        is_busy(&self.state)
    }

    pub fn state_label(&self) -> &'static str {
        state_label(&self.state)
    }

    pub fn interrupted(&self) -> bool {
        matches!(self.state, AgentState::Interrupted)
    }

    pub fn failed(&self) -> Option<&str> {
        match &self.state {
            AgentState::Failed(message) => Some(message),
            _ => None,
        }
    }

    pub fn time_label(&self) -> String {
        time_label(&self.seen_at)
    }

    pub fn usage_parts(&self) -> Vec<String> {
        usage_parts(&self.usage)
    }

    pub fn context_label(&self) -> Option<String> {
        context_label(&self.usage)
    }

    pub fn status_label(&self) -> String {
        status_label(&self.usage)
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
    (n > 0).then(|| format!("{sign}{}", KernelClient::token_count(n)))
}

fn usage_parts(usage: &crate::view::TokenMeter) -> Vec<String> {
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

fn context_label(usage: &crate::view::TokenMeter) -> Option<String> {
    (usage.context_tokens > 0).then(|| match usage.context_window.filter(|&w| w > 0) {
        Some(window) => format!(
            "{}/{}",
            KernelClient::token_count(usage.context_tokens),
            KernelClient::token_count(window.into())
        ),
        None => KernelClient::token_count(usage.context_tokens),
    })
}

fn status_label(usage: &crate::view::TokenMeter) -> String {
    let spent = usage_parts(usage).join(" ");
    match context_label(usage) {
        Some(context) if spent.is_empty() => context,
        Some(context) => format!("{spent} · {context}"),
        None => spent,
    }
}
