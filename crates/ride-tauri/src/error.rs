use ride_kernel::{KernelBootError, KernelError};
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

impl From<KernelError> for Failure {
    fn from(err: KernelError) -> Self {
        let code = match &err {
            KernelError::Http { status: 403, .. } => "forbidden".to_string(),
            KernelError::Http { .. } => "api".to_string(),
            other => other.code().to_string(),
        };
        Self {
            code,
            message: err.reason(),
            status: err.status(),
            detail: err.detail().map(str::to_string),
        }
    }
}

impl From<KernelBootError> for Failure {
    fn from(err: KernelBootError) -> Self {
        match err {
            KernelBootError::ConfigParse { path, message } => Self {
                code: "config_parse".into(),
                message,
                status: None,
                detail: Some(path.display().to_string()),
            },
            KernelBootError::Bind { addr, message } => Self {
                code: "daemon_bind".into(),
                message,
                status: None,
                detail: Some(addr.to_string()),
            },
            KernelBootError::AlreadyRunning(pid) => Self {
                code: "daemon_running".into(),
                message: format!(
                    "ride daemon is already running{}; stop it first",
                    pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
                ),
                status: None,
                detail: pid.map(|pid| pid.to_string()),
            },
            KernelBootError::Wasm(message) => Self {
                code: "daemon_wasm".into(),
                message,
                status: None,
                detail: None,
            },
            KernelBootError::Auth(message) => Self {
                code: "unauthorized".into(),
                message,
                status: Some(401),
                detail: None,
            },
            KernelBootError::Io(source) => Self {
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

    #[test]
    fn kernel_errors_keep_snake_case_codes() {
        let mapped: Failure = KernelError::Unauthorized("no token".into()).into();
        assert_eq!(mapped.code, "unauthorized");
        assert_eq!(mapped.status, Some(401));

        let mapped: Failure = KernelError::Http {
            status: 403,
            message: "denied".into(),
        }
        .into();
        assert_eq!(mapped.code, "forbidden");
        assert_eq!(mapped.status, Some(403));

        let mapped: Failure = KernelError::Http {
            status: 502,
            message: "bad gateway".into(),
        }
        .into();
        assert_eq!(mapped.code, "api");
        assert_eq!(mapped.status, Some(502));
    }

    #[test]
    fn daemon_errors_preserve_detail_fields() {
        let mapped: Failure = KernelBootError::AlreadyRunning(Some(4242)).into();
        assert_eq!(mapped.code, "daemon_running");
        assert_eq!(mapped.detail.as_deref(), Some("4242"));
    }
}
