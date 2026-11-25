//! What can go wrong between here and a daemon.

use ride_std_conversation::wire::Failure;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("http error: {0}")]
    Transport(String),
    #[error("api error {status}: {failure}")]
    Api { status: u16, failure: Failure },
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

impl From<crate::BusError> for ApiError {
    fn from(err: crate::BusError) -> Self {
        match err.status {
            Some(status) => ApiError::Api {
                status,
                failure: Failure {
                    code: err.code,
                    message: err.message,
                    status: Some(status),
                    detail: err.detail,
                },
            },
            None => ApiError::Other(err.message),
        }
    }
}

impl From<Failure> for ApiError {
    fn from(failure: Failure) -> Self {
        ApiError::Api {
            status: failure.status.unwrap_or(500),
            failure,
        }
    }
}

impl ApiError {
    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn failure(&self) -> Failure {
        match self {
            ApiError::Api { failure, .. } => failure.clone(),
            ApiError::Transport(message) => Failure::new("transport", message.clone()),
            ApiError::Json(err) => Failure::new("json", chain(err)),
            ApiError::Io(err) => Failure::new("io", chain(err)),
            ApiError::Other(message) => Failure::new("other", message.clone()),
        }
    }

    pub fn reason(&self) -> String {
        self.failure().message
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
