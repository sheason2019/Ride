//! What can go wrong between here and a daemon.

use crate::config::ConfigError;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("api error {status}: {failure}")]
    Api { status: u16, failure: Failure },
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// An event stream that broke off mid-event.
    #[error(transparent)]
    Sse(#[from] eventsource_stream::EventStreamError<reqwest::Error>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// This client could not sign its access token.
    #[error(transparent)]
    Credential(#[from] crate::credential::CredentialError),
    #[error("{0}")]
    Other(String),
}

impl ApiError {
    /// The status the daemon refused with, when it answered at all.
    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// The failure as a client receives it.
    pub fn failure(&self) -> Failure {
        match self {
            ApiError::Api { failure, .. } => failure.clone(),
            ApiError::Http(err) => {
                let mut failure = Failure::new("transport", chain(err));
                if let Some(url) = err.url() {
                    failure.detail = Some(url.to_string());
                }
                failure
            }
            ApiError::Json(err) => Failure::new("json", chain(err)),
            ApiError::Sse(err) => Failure::new("stream", chain(err)),
            ApiError::Io(err) => Failure::new("io", chain(err)),
            ApiError::Credential(err) => Failure::new("credential", chain(err)),
            ApiError::Other(message) => Failure::new("other", message.clone()),
        }
    }

    /// What went wrong as a reader takes it in.
    pub fn reason(&self) -> String {
        self.failure().message
    }
}

/// A daemon failure as clients receive it: a stable code, the technical
/// message, and the HTTP status when the daemon refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct Failure {
    /// A stable machine-readable kind.
    pub code: String,
    /// The underlying error, for logs and the details view.
    pub message: String,
    /// The status the daemon refused with, when it answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Extra technical context, such as the config path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Failure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub(crate) fn from_http(status: u16, body: &str) -> Self {
        #[derive(Deserialize)]
        struct Envelope {
            error: serde_json::Value,
        }
        let parsed =
            serde_json::from_str::<Envelope>(body)
                .ok()
                .and_then(|envelope| match envelope.error {
                    serde_json::Value::String(message) => Some(Failure::new("api", message)),
                    other => serde_json::from_value::<Failure>(other).ok(),
                });
        match parsed {
            Some(mut failure) => {
                if failure.status.is_none() {
                    failure.status = Some(status);
                }
                failure
            }
            None => {
                let message = if body.trim().is_empty() {
                    format!("HTTP {status}")
                } else {
                    body.trim().to_string()
                };
                Failure::new("api", message).with_status(status)
            }
        }
    }
}

impl From<&ApiError> for Failure {
    fn from(err: &ApiError) -> Self {
        err.failure()
    }
}

impl From<ApiError> for Failure {
    fn from(err: ApiError) -> Self {
        err.failure()
    }
}

impl From<&ConfigError> for Failure {
    fn from(err: &ConfigError) -> Self {
        match err {
            ConfigError::Parse { path, source } => Failure::new("config_parse", source.to_string())
                .with_detail(path.display().to_string()),
            ConfigError::Io(source) => Failure::new("config_io", source.to_string()),
            ConfigError::Serialize(source) => Failure::new("config_serialize", source.to_string()),
        }
    }
}

impl From<ConfigError> for Failure {
    fn from(err: ConfigError) -> Self {
        Failure::from(&err)
    }
}

/// The error and each cause beneath it, in one line.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let part = cause.to_string();
        if !part.is_empty() && !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = cause.source();
    }
    text
}
