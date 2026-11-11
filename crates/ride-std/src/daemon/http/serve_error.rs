//! The serving adapter's error: maps domain errors onto HTTP status codes.

use super::{Failure, ServerResponse};
use crate::daemon::config::ConfigError;
use crate::runtime::{AgentError, RideError};

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("{0}")]
    InvalidRequest(String),

    #[error("bad body: {0}")]
    Body(String),

    #[error(transparent)]
    Domain(#[from] RideError),

    #[error(transparent)]
    Config(#[from] ConfigError),

    #[error(transparent)]
    Credential(#[from] crate::daemon::credential::CredentialError),
}

impl ServeError {
    pub fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Self> {
        serde_json::from_slice(body).map_err(|e| Self::Body(e.to_string()))
    }

    pub(crate) fn status_code(&self) -> u16 {
        match self {
            ServeError::InvalidRequest(_) | ServeError::Body(_) => 400,
            ServeError::Domain(err) => match err {
                RideError::UnknownAgent { .. }
                | RideError::UnknownNarrator { .. }
                | RideError::UnknownStory { .. }
                | RideError::UnknownCharacter { .. } => 404,
                RideError::AgentNameTaken { .. }
                | RideError::CharacterNameTaken { .. }
                | RideError::UnknownModel { .. }
                | RideError::NoModel { .. }
                | RideError::UnknownRecord { .. }
                | RideError::UnknownCommand { .. }
                | RideError::Usage { .. } => 400,
                RideError::Agent(AgentError::Busy) => 409,
                _ => 500,
            },
            ServeError::Config(_) | ServeError::Credential(_) => 500,
        }
    }

    pub(crate) fn failure(&self) -> Failure {
        let status = self.status_code();
        let mut failure = match self {
            ServeError::InvalidRequest(message) => Failure::new("invalid_request", message.clone()),
            ServeError::Body(err) => Failure::new("bad_body", err.clone()),
            ServeError::Domain(err) => Failure::from(err),
            ServeError::Config(err) => Failure::from(err),
            ServeError::Credential(err) => Failure::new("credential", err.to_string()),
        };
        failure.status = Some(status);
        failure
    }

    pub(crate) fn into_response(self) -> ServerResponse {
        let status = self.status_code();
        let failure = self.failure();
        ServerResponse::json(status, &serde_json::json!({ "error": failure }))
    }

    pub(crate) fn into_ws_error(self) -> String {
        let status = self.status_code();
        let body = serde_json::to_string(&serde_json::json!({ "error": self.failure() }))
            .unwrap_or_default();
        format!("{status}:{body}")
    }
}

impl From<&RideError> for Failure {
    fn from(err: &RideError) -> Self {
        let code = match err {
            RideError::Agent(AgentError::Busy) => "agent_busy",
            RideError::Agent(_) => "agent",
            RideError::Io(_) => "io",
            RideError::Json(_) => "json",
            RideError::Corrupt(_) => "corrupt",
            RideError::UnknownAgent { .. } => "unknown_agent",
            RideError::UnknownNarrator { .. } => "unknown_narrator",
            RideError::UnknownStory { .. } => "unknown_story",
            RideError::UnknownCharacter { .. } => "unknown_character",
            RideError::CharacterNameTaken { .. } => "character_name_taken",
            RideError::Closed => "closed",
            RideError::AgentNameTaken { .. } => "agent_name_taken",
            RideError::UnknownModel { .. } => "unknown_model",
            RideError::NoModel { .. } => "no_model",
            RideError::UnknownRecord { .. } => "unknown_record",
            RideError::UnknownQuestion { .. } => "unknown_question",
            RideError::UnknownCommand { .. } => "unknown_command",
            RideError::Usage { .. } => "usage",
        };
        Failure::new(code, err.to_string())
    }
}

impl From<ServeError> for ServerResponse {
    fn from(err: ServeError) -> Self {
        err.into_response()
    }
}
