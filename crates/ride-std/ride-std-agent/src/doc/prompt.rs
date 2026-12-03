//! History row ↔ engine Entry conversion and compaction context slicing.

use crate::doc::engine::Entry;
use crate::doc::model as store_model;
use crate::ride::std_provider::types::Usage;
use uuid::Uuid;

pub use crate::doc::engine::{Body as Prompt, State};

pub fn entry(record: &store_model::prompts::Model) -> Entry {
    Entry {
        id: record.id,
        at: record.created_at,
        body: record.prompt.clone(),
        usage: record.usage(),
        state: record.state,
        thinking_started_at: record.thinking_started_at,
        thinking_ended_at: record.thinking_ended_at,
    }
}

pub fn record(entry: &Entry, after: Option<Uuid>) -> store_model::prompts::Model {
    let usage = entry.usage.unwrap_or(Usage {
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
    });
    store_model::prompts::Model {
        id: entry.id,
        parent_id: after,
        created_at: entry.at,
        prompt: entry.body.clone(),
        tokens: crate::doc::model::prompts::Tokens {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
        },
        state: entry.state,
        thinking_started_at: entry.thinking_started_at,
        thinking_ended_at: entry.thinking_ended_at,
    }
}

pub fn context_slice(chain: &[store_model::prompts::Model]) -> Vec<store_model::prompts::Model> {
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

pub fn entries(chain: &[store_model::prompts::Model]) -> Vec<Entry> {
    context_slice(chain).iter().map(entry).collect()
}

pub fn compacts(record: &store_model::prompts::Model) -> bool {
    matches!(record.prompt, Prompt::Compaction(_)) && record.state == State::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::State as RecordState;
    use crate::doc::engine::Compaction;
    use crate::doc::model::prompts;
    use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt, Role};
    use chrono::Utc;

    fn message(id: u128, role: Role) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(id),
            parent_id: None,
            created_at: Utc::now(),
            prompt: Prompt::Provider(CorePrompt::new(
                role,
                vec![ContentBlock::Text(format!("record {id}"))],
            )),
            tokens: crate::doc::model::prompts::Tokens::default(),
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
                content: vec![ContentBlock::Text("summary".into())],
                kept_from: kept_from.map(Uuid::from_u128),
            }),
            tokens: crate::doc::model::prompts::Tokens::default(),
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
}
