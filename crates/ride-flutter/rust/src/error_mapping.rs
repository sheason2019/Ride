//! The typed error vocabularies mapped onto the stable `Failure` codes the
//! Dart side switches on. Kept out of `api.rs` so that file's production half
//! stays inside the project's size ceiling; the public `Failure` shape and the
//! exported function signatures are unchanged, so the bridge needs no regen.

use crate::api::Failure;
use ride_kernel::{DaemonError, KernelError};
use ride_std_types::ClientError;

/// The WIT `client-error` variants are the stable vocabulary a screen reads
/// through `failure.code`. Every variant is spelled out here — no wildcard —
/// so adding one to the contract forces this mapping to be updated too.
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
        ClientError::from(err).into()
    }
}

/// A boot failure is named by the daemon itself, not by a client variant, so
/// its stable codes are produced here directly and keep their `detail`.
impl From<DaemonError> for Failure {
    fn from(err: DaemonError) -> Self {
        use DaemonError;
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
