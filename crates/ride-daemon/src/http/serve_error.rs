//! The serving adapter's error: what a handler turns into an HTTP response.
//! Domain facts ride through as [`ServeError::Domain`] and keep their status
//! mapping here — once, in the adapter, not in the domain crate. The
//! request-shape and server-side failures are the adapter's own; the domain
//! has never heard of them. Binding the listener is process start-up, not a
//! request's failure, so it is reported by `DaemonError`.

use super::Failure;
use crate::config::ConfigError;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ride_runtime::{AgentError, RideError};

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// The request the client made is malformed: an unknown parameter, an
    /// undecodable id.
    #[error("{0}")]
    InvalidRequest(String),

    /// A JSON body the extractor could not read.
    #[error(transparent)]
    Body(#[from] JsonRejection),

    /// A domain fact refused the request; the status it implies is mapped
    /// in the adapter below.
    #[error(transparent)]
    Domain(#[from] RideError),

    /// The home's `config.json`, read again, is unreadable or invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// The remote secret, read again, could not be stretched.
    #[error(transparent)]
    Credential(#[from] crate::credential::CredentialError),
}

impl ServeError {
    /// The status this failure answers with. Server-side failures are the
    /// default: only the request's fault or a named domain fact map elsewhere.
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            ServeError::InvalidRequest(_) | ServeError::Body(_) => StatusCode::BAD_REQUEST,
            ServeError::Domain(err) => match err {
                RideError::UnknownAgent { .. }
                | RideError::UnknownNarrator { .. }
                | RideError::UnknownStory { .. }
                | RideError::UnknownCharacter { .. } => StatusCode::NOT_FOUND,
                RideError::AgentNameTaken { .. }
                | RideError::CharacterNameTaken { .. }
                | RideError::UnknownModel { .. }
                | RideError::NoModel { .. }
                | RideError::UnknownRecord { .. }
                | RideError::UnknownCommand { .. }
                | RideError::Usage { .. } => StatusCode::BAD_REQUEST,
                // A run is in flight: the request is valid and must wait for it.
                RideError::Agent(AgentError::Busy) => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            },
            ServeError::Config(_) | ServeError::Credential(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The failure as clients receive it, with the status it answers with.
    pub(crate) fn failure(&self) -> Failure {
        let status = self.status().as_u16();
        let mut failure = match self {
            ServeError::InvalidRequest(message) => Failure::new("invalid_request", message.clone()),
            ServeError::Body(err) => Failure::new("bad_body", err.to_string()),
            ServeError::Domain(err) => Failure::from(err),
            ServeError::Config(err) => Failure::from(err),
            ServeError::Credential(err) => Failure::new("credential", err.to_string()),
        };
        failure.status = Some(status);
        failure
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

impl IntoResponse for ServeError {
    fn into_response(self) -> Response {
        let status = self.status();
        let failure = self.failure();
        (status, axum::Json(serde_json::json!({ "error": failure }))).into_response()
    }
}

/// The text-bodied handlers answer a failure as the status and the message,
/// so their `?` converts a [`ServeError`] into that pair.
impl From<ServeError> for (StatusCode, String) {
    fn from(err: ServeError) -> Self {
        (err.status(), err.to_string())
    }
}
