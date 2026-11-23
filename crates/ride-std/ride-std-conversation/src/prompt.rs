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

/// The entry `record` keeps.
pub fn entry(record: &model::prompts::Model) -> Entry {
    Entry {
        id: record.id,
        at: record.created_at,
        body: record.prompt.clone().into(),
        usage: record.usage(),
        state: record.state.into(),
        thinking_started_at: record.thinking_started_at,
        thinking_ended_at: record.thinking_ended_at,
    }
}

/// The record that keeps `entry`, after the record `after`.
pub fn record(entry: &Entry, after: Option<Uuid>) -> model::prompts::Model {
    let usage = entry.usage.unwrap_or_default();
    model::prompts::Model {
        id: entry.id,
        parent_id: after,
        created_at: entry.at,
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

/// The records the current context is made of: no summary, the whole chain;
/// with one, the summary first, the tail it kept (`kept_from`) in time order,
/// then everything written after it. An older summary inside the kept range
/// is dropped: its content is already folded into the newest one.
pub fn context_slice(chain: &[model::prompts::Model]) -> Vec<model::prompts::Model> {
    let Some(c_idx) = chain.iter().rposition(compacts) else {
        return chain.to_vec();
    };
    let kept_from = match &chain[c_idx].prompt {
        Prompt::Compaction(compaction) => compaction.kept_from,
        _ => None,
    };
    let mut out = Vec::with_capacity(chain.len() - c_idx + 16);
    out.push(chain[c_idx].clone());
    if let Some(k_id) = kept_from
        && let Some(k_idx) = chain[..c_idx].iter().position(|record| record.id == k_id)
    {
        out.extend(
            chain[k_idx..c_idx]
                .iter()
                .filter(|record| !matches!(&record.prompt, Prompt::Compaction(_)))
                .cloned(),
        );
    }
    out.extend_from_slice(&chain[c_idx + 1..]);
    out
}

/// The history an agent goes on from: the chain from its last compaction on,
/// with the tail that summary chose to keep.
pub fn entries(chain: &[model::prompts::Model]) -> Vec<Entry> {
    context_slice(chain).iter().map(entry).collect()
}

/// Whether `record` replaces everything before it: a summary written whole.
pub fn compacts(record: &model::prompts::Model) -> bool {
    matches!(record.prompt, Prompt::Compaction(_)) && record.state == State::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State as RecordState;
    use crate::conversation::Conversation;
    use crate::store::model::prompts;
    use chrono::Utc;
    use ride_std_core::types::{ContentBlock, Prompt as CorePrompt, Role};

    fn message(id: u128, role: Role) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(id),
            parent_id: None,
            created_at: Utc::now(),
            prompt: Prompt::Provider(CorePrompt::new(
                role,
                vec![ContentBlock::Text {
                    text: format!("record {id}"),
                }],
            )),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: RecordState::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn summary(id: u128, kept_from: Option<u128>) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(id),
            parent_id: None,
            created_at: Utc::now(),
            prompt: Prompt::Compaction(Compaction {
                content: vec![ContentBlock::Text {
                    text: "summary".into(),
                }],
                kept_from: kept_from.map(Uuid::from_u128),
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: RecordState::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn ids(records: &[prompts::Model]) -> Vec<u128> {
        records.iter().map(|record| record.id.as_u128()).collect()
    }

    #[test]
    fn a_chain_without_a_summary_is_the_whole_history() {
        let chain = vec![message(0, Role::User), message(1, Role::Assistant)];
        assert_eq!(ids(&context_slice(&chain)), vec![0, 1]);
    }

    #[test]
    fn a_summary_without_a_tail_replaces_everything_before_it() {
        let chain = vec![
            message(0, Role::User),
            summary(1, None),
            message(2, Role::Assistant),
        ];
        assert_eq!(ids(&context_slice(&chain)), vec![1, 2]);
    }

    #[test]
    fn a_summary_keeps_the_tail_it_names() {
        let chain = vec![
            message(0, Role::User),
            message(1, Role::Assistant),
            message(2, Role::User),
            summary(3, Some(1)),
            message(4, Role::Assistant),
        ];
        assert_eq!(ids(&context_slice(&chain)), vec![3, 1, 2, 4]);
    }

    #[test]
    fn a_second_summary_folds_the_first_one_away() {
        let chain = vec![
            message(0, Role::User),
            message(1, Role::Assistant),
            message(2, Role::User),
            summary(3, Some(1)),
            message(4, Role::Assistant),
            message(5, Role::User),
            summary(6, Some(2)),
            message(7, Role::Assistant),
        ];
        assert_eq!(ids(&context_slice(&chain)), vec![6, 2, 4, 5, 7]);
    }

    #[test]
    fn context_slicing_eats_its_own_output() {
        let chain = vec![
            message(0, Role::User),
            message(1, Role::Assistant),
            message(2, Role::User),
            summary(3, Some(1)),
            message(4, Role::Assistant),
            message(5, Role::User),
            summary(6, Some(2)),
            message(7, Role::Assistant),
        ];
        let once = context_slice(&chain);
        assert_eq!(context_slice(&once), once);
    }

    #[test]
    fn a_snapshot_roundtrip_keeps_the_tail_anchor() {
        let chain = vec![
            message(0, Role::User),
            message(1, Role::Assistant),
            summary(2, Some(1)),
        ];
        let conversation = Conversation::from_records(&chain).expect("a conversation");
        let snapshot = conversation.snapshot().expect("a snapshot");
        let reopened = Conversation::open_snapshot(&snapshot).expect("the snapshot opens");
        let entries = reopened.entries();
        let Prompt::Compaction(compaction) = &entries[2].prompt else {
            panic!("the third record is the summary");
        };
        assert_eq!(compaction.kept_from, Some(Uuid::from_u128(1)));
    }
}
