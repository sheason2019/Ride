//! Serving adapter responses and domain-error status mapping.

pub use crate::client::api_error::Failure;
pub use crate::client::http::header_value;

use serde::Serialize;

#[derive(Debug, Clone)]
pub struct ServerResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl ServerResponse {
    pub fn json<T: Serialize>(status: u16, value: &T) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_default();
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body,
        }
    }

    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), content_type.into())],
            body,
        }
    }

    pub fn text(status: u16, text: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
            body: text.into().into_bytes(),
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

// The serving adapter's error: maps domain errors onto HTTP status codes.

use crate::workspace::{AgentError, RideError};

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("{0}")]
    InvalidRequest(String),

    #[error("bad body: {0}")]
    Body(String),

    #[error(transparent)]
    Domain(#[from] RideError),
}

impl ServeError {
    pub fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Self> {
        serde_json::from_slice(body).map_err(|e| Self::Body(e.to_string()))
    }

    pub(crate) fn status_code(&self) -> u16 {
        match self {
            ServeError::InvalidRequest(_) | ServeError::Body(_) => 400,
            ServeError::Domain(err) => match err {
                RideError::UnknownAgent { .. } => 404,
                RideError::AgentNameTaken { .. }
                | RideError::UnknownModel { .. }
                | RideError::NoModel { .. }
                | RideError::UnknownRecord { .. }
                | RideError::UnknownCommand { .. }
                | RideError::Usage { .. } => 400,
                RideError::Agent(AgentError::Busy) => 409,
                _ => 500,
            },
        }
    }

    pub(crate) fn failure(&self) -> Failure {
        let status = self.status_code();
        let mut failure = match self {
            ServeError::InvalidRequest(message) => Failure::new("invalid_request", message.clone()),
            ServeError::Body(err) => Failure::new("bad_body", err.clone()),
            ServeError::Domain(err) => Failure::from(err),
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
