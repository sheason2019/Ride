use ride_kernel::{KernelBootError, KernelError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: String,
    pub message: String,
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
            detail: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "internal".into(),
            message: message.into(),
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
        Self {
            code: err.code().to_string(),
            message: err.reason(),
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
                detail: Some(path.display().to_string()),
            },
            KernelBootError::Bind { addr, message } => Self {
                code: "central_bind".into(),
                message,
                detail: Some(addr.to_string()),
            },
            KernelBootError::AlreadyRunning(pid) => Self {
                code: "central_running".into(),
                message: format!(
                    "ride central is already running{}; stop it first",
                    pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
                ),
                detail: pid.map(|pid| pid.to_string()),
            },
            KernelBootError::Wasm(message) => Self {
                code: "central_wasm".into(),
                message,
                detail: None,
            },
            KernelBootError::Auth(message) => Self {
                code: "unauthorized".into(),
                message,
                detail: None,
            },
            KernelBootError::Io(source) => Self {
                code: "central_io".into(),
                message: source.to_string(),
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

        let mapped: Failure = KernelError::Forbidden("denied".into()).into();
        assert_eq!(mapped.code, "forbidden");

        let mapped: Failure = KernelError::NotFound("missing".into()).into();
        assert_eq!(mapped.code, "not_found");
    }

    #[test]
    fn central_errors_preserve_detail_fields() {
        let mapped: Failure = KernelBootError::AlreadyRunning(Some(4242)).into();
        assert_eq!(mapped.code, "central_running");
        assert_eq!(mapped.detail.as_deref(), Some("4242"));
    }
}
