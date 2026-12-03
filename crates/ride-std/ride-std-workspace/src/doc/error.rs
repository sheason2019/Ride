//! The workspace's refusal vocabulary, as the wire translation layer reports it.

use thiserror::Error;
use uuid::Uuid;

#[derive(Error, Debug)]
pub enum RideError {
    #[error(transparent)]
    Agent(#[from] crate::doc::engine::AgentError),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid stored json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("corrupt store: {0}")]
    Corrupt(String),

    #[error("agent `{id}` not found")]
    UnknownAgent { id: String },

    #[error("the workspace is closed")]
    Closed,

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

    #[error("bus: {0}")]
    Bus(String),
}

impl From<&RideError> for crate::doc::wire::Failure {
    fn from(err: &RideError) -> Self {
        use crate::doc::wire::Failure;
        let status = status_code(err);
        Failure::new(failure_code(err), err.to_string()).with_status(status)
    }
}

fn failure_code(err: &RideError) -> &'static str {
    match err {
        RideError::Agent(crate::doc::engine::AgentError::Busy) => "agent_busy",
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
