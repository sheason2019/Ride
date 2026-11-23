//! One record of an agent's conversation, as the agent's Loro document keeps
//! it: the same shape a client reads.

use crate::{Prompt, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: Uuid,
    /// The record this one follows in its chain.
    pub parent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub prompt: Prompt,
    /// What the provider counted of the request that wrote an answer or a
    /// summary: each none where it was not reported, and all none on any
    /// other record.
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
    /// How far an answer or a summary got: rewritten while it is written,
    /// and once more as it ends.
    #[serde(default)]
    pub state: State,
    /// When the answer's thinking began, and when it gave way to what
    /// follows; none for an answer that did not think. The client works the
    /// elapsed time out from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_started_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_ended_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl Model {
    /// The metadata attached to a provider prompt, or an empty map for a row
    /// that carries none.
    pub fn extra(&self) -> &ride_std_core::types::Extra {
        static EMPTY: std::sync::LazyLock<ride_std_core::types::Extra> =
            std::sync::LazyLock::new(ride_std_core::types::Extra::new);
        match &self.prompt {
            Prompt::Provider(prompt) => &prompt.extra,
            _ => &EMPTY,
        }
    }

    /// What the provider counted of the request that wrote it, if anything.
    pub fn usage(&self) -> Option<ride_std_core::types::Usage> {
        let usage = ride_std_core::types::Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
        };
        (!usage.is_empty()).then_some(usage)
    }
}
