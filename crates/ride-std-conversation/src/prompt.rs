//! What a history row holds, and who sent it.
//!
//! A [`Prompt`] is what the provider is sent, where a compaction cut the
//! history, or a notice the agent never reads. Who sent a prompt is kept on
//! its row beside it, as the agent's entry carries it; the model reads it as a
//! line before the prompt. A row and an entry turn into each other. System
//! prompts are worked out, not kept.

use crate::store::model;
use ride_std_core::engine::{Body, Entry};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use ride_std_core::engine::{Compaction, Notice};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    /// A prompt as the provider is sent it.
    Provider(ride_std_core::types::Prompt),
    Compaction(Compaction),
    Notice(Notice),
}

impl From<Body> for Prompt {
    fn from(body: Body) -> Self {
        match body {
            Body::Provider(prompt) => Prompt::Provider(prompt),
            Body::Compaction(compaction) => Prompt::Compaction(compaction),
            Body::Notice(notice) => Prompt::Notice(notice),
        }
    }
}

impl From<Prompt> for Body {
    fn from(prompt: Prompt) -> Self {
        match prompt {
            Prompt::Provider(prompt) => Body::Provider(prompt),
            Prompt::Compaction(compaction) => Body::Compaction(compaction),
            Prompt::Notice(notice) => Body::Notice(notice),
        }
    }
}

/// How far an answer or a summary got, as its row keeps it; every other row
/// is done. The agent's [`ride_std_core::engine::State`], in a column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    /// Still being written: its content is the document's `draft` until the
    /// record is settled whole.
    Writing,
    /// Stopped before it was written whole. A summary cut short replaces
    /// nothing.
    Cut,
}

impl From<ride_std_core::engine::State> for State {
    fn from(state: ride_std_core::engine::State) -> Self {
        match state {
            ride_std_core::engine::State::Done => State::Done,
            ride_std_core::engine::State::Writing => State::Writing,
            ride_std_core::engine::State::Cut => State::Cut,
        }
    }
}

impl From<State> for ride_std_core::engine::State {
    fn from(state: State) -> Self {
        match state {
            State::Done => ride_std_core::engine::State::Done,
            State::Writing => ride_std_core::engine::State::Writing,
            State::Cut => ride_std_core::engine::State::Cut,
        }
    }
}

pub use ride_std_core::engine::{Sender, SenderInfo};

/// The entry `record` keeps.
pub fn entry(record: &model::prompts::Model) -> Entry<SenderInfo> {
    Entry {
        id: record.id,
        at: record.created_at,
        body: record.prompt.clone().into(),
        meta: record.sender.clone(),
        usage: record.usage(),
        state: record.state.into(),
        thinking_started_at: record.thinking_started_at,
        thinking_ended_at: record.thinking_ended_at,
    }
}

/// The record that keeps `entry`, after the record `after`.
pub fn record(entry: &Entry<SenderInfo>, after: Option<Uuid>) -> model::prompts::Model {
    let usage = entry.usage.unwrap_or_default();
    model::prompts::Model {
        id: entry.id,
        parent_id: after,
        created_at: entry.at,
        sender: entry.meta.clone(),
        prompt: entry.body.clone().into(),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        state: entry.state.into(),
        thinking_started_at: entry.thinking_started_at,
        thinking_ended_at: entry.thinking_ended_at,
    }
}

/// The history an agent goes on from: the chain from its last compaction on.
pub fn entries(chain: &[model::prompts::Model]) -> Vec<Entry<SenderInfo>> {
    let start = chain.iter().rposition(compacts).unwrap_or(0);
    chain[start..].iter().map(entry).collect()
}

/// Whether `record` replaces everything before it: a summary written whole.
pub fn compacts(record: &model::prompts::Model) -> bool {
    matches!(record.prompt, Prompt::Compaction(_)) && record.state == State::Done
}
