use thiserror::Error;
use uuid::Uuid;

#[derive(Error, Debug)]
pub enum RideError {
    #[error(transparent)]
    Agent(#[from] crate::agent::AgentError),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid stored json: {0}")]
    Json(#[from] serde_json::Error),

    /// A row this code expects and does not find.
    #[error("corrupt store: {0}")]
    Corrupt(String),

    #[error("agent `{id}` not found")]
    UnknownAgent { id: String },

    #[error("narrator save `{id}` not found")]
    UnknownNarrator { id: String },

    #[error("story `{id}` not found")]
    UnknownStory { id: String },

    #[error("character `{id}` not found")]
    UnknownCharacter { id: String },

    #[error("character name `{name}` is already taken in this story")]
    CharacterNameTaken { name: String },

    #[error("the workspace is closed")]
    Closed,

    /// Agent names are unique across the workspace.
    #[error("agent name `{name}` is already taken")]
    AgentNameTaken { name: String },

    #[error("model `{model}` is not in the workspace's config.json")]
    UnknownModel { model: String },

    #[error("agent `{id}` has no model")]
    NoModel { id: String },

    #[error("record `{id}` is not in agent `{agent_id}`'s history")]
    UnknownRecord { agent_id: String, id: Uuid },

    #[error("question `{id}` is not waiting for an answer")]
    UnknownQuestion { id: String },

    #[error("unknown command `/{name}`")]
    UnknownCommand { name: String },

    #[error("usage: {usage}")]
    Usage { usage: String },
}
