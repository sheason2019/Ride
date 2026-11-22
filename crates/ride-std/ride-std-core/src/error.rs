//! Provider errors and the workspace's refusal vocabulary, as the wire
//! translation layer reports them.

use thiserror::Error;
use uuid::Uuid;

#[derive(Error, Debug)]
pub enum ProviderError {
    /// A transport error reported across the kernel bus.
    #[error("{0}")]
    Transport(String),

    /// An event of the reply did not parse.
    #[error("unparsable event: {0}")]
    Parse(#[from] serde_json::Error),

    /// The provider reported an error inside the reply.
    #[error("{kind}: {message}")]
    Api { kind: String, message: String },
}

#[derive(Error, Debug)]
pub enum RideError {
    #[error(transparent)]
    Agent(#[from] crate::engine::AgentError),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid stored json: {0}")]
    Json(#[from] serde_json::Error),

    /// A row this code expects and does not find.
    #[error("corrupt store: {0}")]
    Corrupt(String),

    #[error("agent `{id}` not found")]
    UnknownAgent { id: String },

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

    #[error("unknown command `/{name}`")]
    UnknownCommand { name: String },

    #[error("usage: {usage}")]
    Usage { usage: String },

    /// A frame the bus refused, or one the far side answered with a refusal:
    /// what it says, as the caller reads it.
    #[error("bus: {0}")]
    Bus(String),
}

impl From<&RideError> for crate::wire::Failure {
    fn from(err: &RideError) -> Self {
        use crate::wire::Failure;
        let status = status_code(err);
        Failure::new(failure_code(err), err.to_string()).with_status(status)
    }
}

/// The failure code a refusal of this kind reads as.
fn failure_code(err: &RideError) -> &'static str {
    match err {
        RideError::Agent(crate::engine::AgentError::Busy) => "agent_busy",
        RideError::Agent(_) => "agent",
        RideError::Io(_) => "io",
        RideError::Json(_) => "json",
        RideError::Corrupt(_) => "corrupt",
        RideError::UnknownAgent { .. } => "unknown_agent",
        RideError::Closed => "closed",
        RideError::AgentNameTaken { .. } => "agent_name_taken",
        RideError::UnknownModel { .. } => "unknown_model",
        RideError::NoModel { .. } => "no_model",
        RideError::UnknownRecord { .. } => "unknown_record",
        RideError::UnknownCommand { .. } => "unknown_command",
        RideError::Usage { .. } => "usage",
        RideError::Bus(_) => "bus",
    }
}

/// The status a refusal of this kind answers with.
fn status_code(err: &RideError) -> u16 {
    match err {
        RideError::UnknownAgent { .. }
        | RideError::UnknownModel { .. }
        | RideError::UnknownRecord { .. }
        | RideError::UnknownCommand { .. } => 404,
        RideError::NoModel { .. } | RideError::AgentNameTaken { .. } => 409,
        _ => 500,
    }
}
