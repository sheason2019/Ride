//! An agent, kept in `agents/<id>/agent.json`.

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// An agent's row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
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
}
