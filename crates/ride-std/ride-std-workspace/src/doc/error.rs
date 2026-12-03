//! The workspace's refusal vocabulary: what its own control plane can refuse,
//! and how a refusal from the agent module is carried without being flattened.
//!
//! The agent module owns the agent-side vocabulary (`unknown_agent`,
//! `agent_name_taken`, …) and answers with the code and the HTTP status each
//! one becomes. They arrive here as [`RideError::Agent`] — the code and status
//! kept whole — so the gateway answers with exactly what the agent said.

use thiserror::Error;

#[derive(Error, Debug)]
pub enum RideError {
    /// A refusal the agent module gave, kept with its code and status: the
    /// gateway serves both, so nothing here re-derives them.
    #[error("{message}")]
    Agent {
        code: String,
        message: String,
        status: u16,
    },

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid stored json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("corrupt store: {0}")]
    Corrupt(String),

    #[error("agent `{id}` not found")]
    UnknownAgent { id: String },

    #[error("model `{model}` is not in the workspace's config.json")]
    UnknownModel { model: String },

    #[error("unknown command `/{name}`")]
    UnknownCommand { name: String },

    #[error("usage: {usage}")]
    Usage { usage: String },

    #[error("bus: {0}")]
    Bus(String),
}

impl RideError {
    /// A refusal from the agent module, as the channel carried it.
    pub fn agent(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self::Agent {
            code: code.into(),
            message: message.into(),
            status,
        }
    }

    /// The HTTP status this refusal becomes at the gateway.
    pub fn status(&self) -> u16 {
        match self {
            Self::Agent { status, .. } => *status,
            Self::UnknownAgent { .. } => 404,
            Self::UnknownModel { .. } | Self::UnknownCommand { .. } | Self::Usage { .. } => 400,
            Self::Corrupt(_) | Self::Json(_) | Self::Io(_) | Self::Bus(_) => 500,
        }
    }

    /// The word a screen switches on.
    pub fn code(&self) -> &str {
        match self {
            Self::Agent { code, .. } => code,
            Self::Io(_) => "io",
            Self::Json(_) => "json",
            Self::Corrupt(_) => "corrupt",
            Self::UnknownAgent { .. } => "unknown_agent",
            Self::UnknownModel { .. } => "unknown_model",
            Self::UnknownCommand { .. } => "unknown_command",
            Self::Usage { .. } => "usage",
            Self::Bus(_) => "bus",
        }
    }
}

impl From<&RideError> for crate::doc::wire::Failure {
    fn from(err: &RideError) -> Self {
        crate::doc::wire::Failure::new(err.code(), err.to_string()).with_status(err.status())
    }
}
