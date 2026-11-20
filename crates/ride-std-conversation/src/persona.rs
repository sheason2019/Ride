//! The persona an agent speaks as: what the self-state tool writes and the
//! document keeps, one record of it per conversation.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonaState {
    pub text: String,
    pub updated_at: DateTime<Utc>,
}

/// What an ordinary agent's self is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSelf {
    pub agent_id: String,
    pub name: String,
    /// The public work description shown beside the agent's name.
    #[serde(default)]
    pub description: Option<String>,
    /// The portrait in this agent's media directory, as an `asset:` handle.
    /// A profile field, not part of the branch-scoped self state.
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub persona: Option<PersonaState>,
}
