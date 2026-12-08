use ride_kernel::{DaemonError, KernelError};
use ride_std_client_adapter::ClientError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    pub detail: Option<String>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_request".into(),
            message: message.into(),
            status: Some(400),
            detail: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "internal".into(),
            message: message.into(),
            status: Some(500),
            detail: None,
        }
    }
}

impl From<serde_json::Error> for Failure {
    fn from(err: serde_json::Error) -> Self {
        Self::invalid(err.to_string())
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::invalid(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::invalid(message)
    }
}

impl From<tauri::Error> for Failure {
    fn from(err: tauri::Error) -> Self {
        Self::internal(err.to_string())
    }
}

impl From<ClientError> for Failure {
    fn from(err: ClientError) -> Self {
        match err {
            ClientError::Unauthorized(message) => Self {
                code: "unauthorized".into(),
                message,
                status: Some(401),
                detail: None,
            },
            ClientError::Transport(message) => Self {
                code: "transport".into(),
                message,
                status: None,
                detail: None,
            },
            ClientError::Api(api) => Self {
                code: "api".into(),
                message: api.message,
                status: Some(api.status),
                detail: None,
            },
            ClientError::Stream(message) => Self {
                code: "stream".into(),
                message,
                status: None,
                detail: None,
            },
            ClientError::Credential(message) => Self {
                code: "credential".into(),
                message,
                status: None,
                detail: None,
            },
            ClientError::InvalidUrl(message) => Self {
                code: "url".into(),
                message,
                status: None,
                detail: None,
            },
            ClientError::InvalidRequest(message) => Self {
                code: "invalid_request".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::AgentBusy(message) => Self {
                code: "agent_busy".into(),
                message,
                status: Some(409),
                detail: None,
            },
            ClientError::UnknownAgent(message) => Self {
                code: "unknown_agent".into(),
                message,
                status: Some(404),
                detail: None,
            },
            ClientError::UnknownAsset(message) => Self {
                code: "unknown_asset".into(),
                message,
                status: Some(404),
                detail: None,
            },
            ClientError::AgentNameTaken(message) => Self {
                code: "agent_name_taken".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::UnknownModel(message) => Self {
                code: "unknown_model".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::NoModel(message) => Self {
                code: "no_model".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::UnknownRecord(message) => Self {
                code: "unknown_record".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::UnknownCommand(message) => Self {
                code: "unknown_command".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::Usage(message) => Self {
                code: "usage".into(),
                message,
                status: Some(400),
                detail: None,
            },
            ClientError::Closed(message) => Self {
                code: "closed".into(),
                message,
                status: None,
                detail: None,
            },
            ClientError::Uninitialized(message) => Self {
                code: "client_uninitialized".into(),
                message,
                status: None,
                detail: None,
            },
            ClientError::Other(err) => Self {
                code: err.code,
                message: err.message,
                status: err.status,
                detail: err.detail,
            },
        }
    }
}

impl From<KernelError> for Failure {
    fn from(err: KernelError) -> Self {
        match err {
            KernelError::Http { status, message } => Self {
                code: if status == 403 { "forbidden" } else { "api" }.into(),
                message,
                status: Some(status),
                detail: None,
            },
            other => ClientError::from(other).into(),
        }
    }
}

impl From<DaemonError> for Failure {
    fn from(err: DaemonError) -> Self {
        match err {
            DaemonError::ConfigParse { path, message } => Self {
                code: "config_parse".into(),
                message,
                status: None,
                detail: Some(path.display().to_string()),
            },
            DaemonError::Bind { addr, message } => Self {
                code: "daemon_bind".into(),
                message,
                status: None,
                detail: Some(addr.to_string()),
            },
            DaemonError::AlreadyRunning(pid) => Self {
                code: "daemon_running".into(),
                message: format!(
                    "ride daemon is already running{}; stop it first",
                    pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
                ),
                status: None,
                detail: pid.map(|pid| pid.to_string()),
            },
            DaemonError::Wasm(message) => Self {
                code: "daemon_wasm".into(),
                message,
                status: None,
                detail: None,
            },
            DaemonError::Io(source) => Self {
                code: "daemon_io".into(),
                message: source.to_string(),
                status: None,
                detail: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_client_adapter::bindings::ExternalError;
    use ride_std_client_adapter::view::ApiError as ViewApiError;

    #[test]
    fn client_errors_keep_snake_case_codes() {
        let mapped: Failure = ClientError::Unauthorized("no token".into()).into();
        assert_eq!(mapped.code, "unauthorized");
        assert_eq!(mapped.status, Some(401));

        let mapped: Failure = ClientError::AgentBusy("running".into()).into();
        assert_eq!(mapped.code, "agent_busy");
        assert_eq!(mapped.status, Some(409));

        let mapped: Failure = ClientError::Api(ViewApiError {
            status: 502,
            message: "bad gateway".into(),
        })
        .into();
        assert_eq!(mapped.code, "api");
        assert_eq!(mapped.status, Some(502));

        let mapped: Failure = ClientError::Other(ExternalError {
            code: "third_party".into(),
            message: "refused".into(),
            status: Some(418),
            detail: Some("peer".into()),
        })
        .into();
        assert_eq!(mapped.code, "third_party");
        assert_eq!(mapped.status, Some(418));
        assert_eq!(mapped.detail.as_deref(), Some("peer"));
    }

    #[test]
    fn daemon_errors_preserve_detail_fields() {
        let mapped: Failure = DaemonError::AlreadyRunning(Some(4242)).into();
        assert_eq!(mapped.code, "daemon_running");
        assert_eq!(mapped.detail.as_deref(), Some("4242"));
    }
}
