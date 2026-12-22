//! What can go wrong between here and a daemon.

use crate::protocol::wire::Failure;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("api error {status}: {failure}")]
    Api { status: u16, failure: Failure },
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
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
    pub fn from_bus_error(err: String) -> Self {
        if let Some(msg) = err.strip_prefix("unauthorized: ") {
            return ApiError::from(Failure::new("unauthorized", msg).with_status(401));
        }
        if let Some(rest) = err.strip_prefix("http ")
            && let Some((code_str, msg)) = rest.split_once(": ")
            && let Ok(status) = code_str.parse::<u16>()
        {
            let code = if status == 401 || status == 403 {
                "unauthorized"
            } else {
                "api"
            };
            return ApiError::from(Failure::new(code, msg).with_status(status));
        }
        ApiError::Other(err)
    }

    pub fn failure(&self) -> Failure {
        match self {
            ApiError::Api { failure, .. } => failure.clone(),
            ApiError::Json(err) => Failure::new("json", chain(err)),
            ApiError::Other(message) => Failure::new("other", message.clone()),
        }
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
