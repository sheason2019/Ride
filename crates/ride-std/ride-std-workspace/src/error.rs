//! Error vocabulary for `ride-std-workspace` operations and RPC replies.

use crate::ride::std_persist::types::Failure;
use crate::ride::std_workspace::rpc::RpcError;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum RideError {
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

    #[error("usage: {usage}")]
    Usage { usage: String },

    #[error("bus: {0}")]
    Bus(String),
}

impl RideError {
    pub fn agent(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self::Agent {
            code: code.into(),
            message: message.into(),
            status,
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Agent { status, .. } => *status,
            Self::Usage { .. } => 400,
            Self::Json(_) | Self::Io(_) | Self::Bus(_) => 500,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            Self::Agent { code, .. } => code,
            Self::Io(_) => "io",
            Self::Json(_) => "json",
            Self::Usage { .. } => "usage",
            Self::Bus(_) => "bus",
        }
    }

    pub(crate) fn rpc_error(&self) -> RpcError {
        RpcError {
            code: self.code().to_string(),
            message: self.to_string(),
            status: Some(self.status()),
            detail: None,
        }
    }
}

pub(crate) fn failure(code: impl Into<String>, message: impl Into<String>) -> Failure {
    Failure {
        code: code.into(),
        message: message.into(),
        status: None,
        detail: None,
    }
}

pub(crate) fn failure_with_status(
    code: impl Into<String>,
    message: impl Into<String>,
    status: u16,
) -> Failure {
    Failure {
        status: Some(status),
        ..failure(code, message)
    }
}
