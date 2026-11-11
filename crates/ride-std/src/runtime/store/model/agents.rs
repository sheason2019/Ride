//! An agent: an ordinary one, or a Story's Narrator.

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// An ordinary agent.
pub const AGENT_ROLE: &str = "agent";
/// A Story's Narrator: an agent that plays one Story.
pub const NARRATOR_ROLE: &str = "narrator";

/// An agent, kept in `agents/<id>/agent.json`.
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
    /// [`AGENT_ROLE`] or [`NARRATOR_ROLE`].
    #[serde(default)]
    pub role: String,
    /// The Story a Narrator plays; none for other agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story_id: Option<String>,
    /// A Narrator whose Story reached its ending; a message resumes it.
    #[serde(default)]
    pub archived: bool,
}

impl Model {
    pub fn is_narrator(&self) -> bool {
        self.role == NARRATOR_ROLE
    }

    pub fn is_agent(&self) -> bool {
        self.role == AGENT_ROLE
    }
}
