//! One row of an agent's conversation, as the document stores it and as the
//! persistence module speaks it.
//!
//! This is the mirror `ride-std-persist`'s `Record` must stay byte-compatible
//! with: a field that moves here moves on the wire, and nothing compiles the two
//! together. The counters are grouped rather than written out one per line,
//! because they travel as one thing — what one round cost — in every read and
//! every write.

use crate::doc::{Body as Prompt, State};
use crate::ride::std_provider::types::Usage;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub prompt: Prompt,
    /// What this row cost, inline in the JSON as the four counters it holds.
    #[serde(flatten)]
    pub tokens: Tokens,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

/// The four counters one row carries. They are one value, and every caller
/// reads them together, so they travel as one field that flattens into the
/// row's own JSON object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
}

impl Tokens {
    /// The usage this row reported, when it reported anything at all.
    pub fn usage(self) -> Option<Usage> {
        let usage = Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
        };
        usage.counted().then_some(usage)
    }
}

impl Model {
    /// What this row's round used, when it reported anything at all.
    pub fn usage(&self) -> Option<Usage> {
        self.tokens.usage()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Prompt, Role};

    fn row() -> Model {
        Model {
            id: Uuid::from_u128(1),
            parent_id: Some(Uuid::from_u128(0)),
            created_at: Utc::now(),
            prompt: crate::doc::Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text("hi".into())],
            )),
            tokens: Tokens {
                input_tokens: Some(7),
                output_tokens: Some(3),
                cache_read_tokens: None,
                cache_write_tokens: Some(1),
            },
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    /// The counters stay inline: a reader of `agent.json` and a writer of the
    /// document both see four fields on the row, not one object.
    #[test]
    fn the_counters_flatten_into_the_row() {
        let frame: serde_json::Value = serde_json::to_value(row()).expect("a row serializes");
        assert_eq!(frame["input_tokens"], serde_json::json!(7));
        assert_eq!(frame["cache_write_tokens"], serde_json::json!(1));
        assert!(frame.get("tokens").is_none(), "no nested object");
        let read: Model = serde_json::from_value(frame).expect("a row reads back");
        assert_eq!(read.usage().and_then(|usage| usage.input_tokens), Some(7));
    }

    #[test]
    fn a_row_that_reported_nothing_carries_no_usage() {
        let mut row = row();
        row.tokens = Tokens::default();
        assert_eq!(row.usage(), None);
    }
}
