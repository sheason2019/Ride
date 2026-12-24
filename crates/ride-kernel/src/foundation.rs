//! Layer-0 kernel foundation primitives: protocol constants, core error and
//! identity types, kernel channel identifiers, and shared SHA-256 / TLS helpers.
//!
//! Nothing in this module may depend on higher kernel layers (`host`, `storage`,
//! `auth`, `zenoh_proto`, `wasm`, `shared_*`, `zenoh_net`, `module`, `runtime`).

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.2";

/// The raw WIT source defining `ride:kernel@0.1.2` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../wit/kernel.wit");

/// The WIT interface every isomorphic module implements as its entry point.
pub const MODULE_GUEST_IFACE: &str = "ride:kernel/module-guest@0.1.2";

/// Default TCP port for the central Zenoh router.
pub const DEFAULT_PORT: u16 = 17433;

/// Reserved origin for kernel-owned bus and network channels.
pub const KERNEL_ORIGIN: &str = "host/kernel";

/// Generic flush channel broadcast to mounted peer and embedded-central modules.
pub const KERNEL_FLUSH_CHANNEL: &str = "host/kernel#flush";

/// Kernel configuration RPC and invalidation notification channels.
pub const KERNEL_CONFIG_CHANNEL: &str = "host/kernel#config";
pub const KERNEL_CONFIG_CHANGED_CHANNEL: &str = "host/kernel#config/changed";
pub const KERNEL_CONFIG_APPLY_PREFIX: &str = "host/kernel#config/apply";

/// Kernel shared-state RPC and invalidation notification channels.
pub const KERNEL_STATE_CHANNEL: &str = "host/kernel#state";
pub const KERNEL_STATE_CHANGED_CHANNEL: &str = "host/kernel#state/changed";

/// Local notification published when the Zenoh link transitions to connected.
pub const LINK_UP_CHANNEL: &str = "host/kernel#link/up";

pub(crate) fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// Install the `ring` provider as the process-wide rustls default. Zenoh TLS/QUIC
/// transports and OCI clients read it via `CryptoProvider::get_default()`;
/// idempotent across calls.
pub fn ensure_rustls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns `true` when `raw` identifies a trusted kernel host principal (`host` or `host/*`).
pub fn is_host_principal(raw: &str) -> bool {
    raw == "host" || raw.starts_with("host/")
}

/// Returns `true` when `raw` identifies a trusted UI shell principal (`shell` or `shell/*`).
pub fn is_shell_principal(raw: &str) -> bool {
    raw == "shell" || raw.starts_with("shell/")
}

/// Runtime role of the host node mounting an orchestrator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    #[default]
    Central,
    Peer,
}

/// A host capability a module may explicitly ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DangerousPermission {
    /// Read and write the host filesystem through the `/host` mount.
    HostFs,
    /// Run host processes (`process.spawn`).
    HostExec,
    /// Read host environment variables (never `PWD`).
    HostEnv,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModulePermissions {
    #[serde(default)]
    pub dangerous: Vec<DangerousPermission>,
}

impl ModulePermissions {
    pub fn allows(&self, permission: DangerousPermission) -> bool {
        self.dangerous.contains(&permission)
    }
}

/// Unforgeable global module identifier (`CanonicalId`, `host/<name>`, or `shell/<name>`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModuleKey(pub String);

impl ModuleKey {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn host(name: impl AsRef<str>) -> Self {
        Self(format!("host/{}", name.as_ref()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_host(&self) -> bool {
        is_host_principal(&self.0)
    }

    pub fn is_shell(&self) -> bool {
        is_shell_principal(&self.0)
    }
}

impl fmt::Display for ModuleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Scoped module RPC address carrying the same host/shell principal distinction as [`ModuleKey`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModuleAddress(pub String);

impl ModuleAddress {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn host() -> Self {
        Self("host/host".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_host(&self) -> bool {
        is_host_principal(&self.0)
    }

    pub fn is_shell(&self) -> bool {
        is_shell_principal(&self.0)
    }
}

impl fmt::Display for ModuleAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedModule {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    #[serde(default)]
    pub provides: Vec<String>,
    pub wasm_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_origin_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub central_origin_url: Option<String>,
    #[serde(default)]
    pub central_web_enabled: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub sandbox_dir: PathBuf,
}

/// A failure raised by the kernel's host side.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KernelError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("transport: {0}")]
    Transport(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("module `{module}` trapped: {message}")]
    Trapped { module: String, message: String },
    #[error("module stopped: {0}")]
    Stopped(String),
    #[error("module cancelled: {0}")]
    Cancelled(String),
    #[error("{0}")]
    Internal(String),
}

impl KernelError {
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn not_found(target: impl AsRef<str>) -> Self {
        Self::NotFound(format!("no module handles `{}`", target.as_ref()))
    }

    pub fn trapped(module: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Trapped {
            module: module.into(),
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::Invalid(_) => "invalid_request",
            Self::Unauthorized(_) => "unauthorized",
            Self::Unavailable(_) => "unavailable",
            Self::Transport(_) => "transport",
            Self::Timeout(_) => "timeout",
            Self::Forbidden(_) => "forbidden",
            Self::Refused(_) => "refused",
            Self::Trapped { .. } => "module_trapped",
            Self::Stopped(_) => "module_stopped",
            Self::Cancelled(_) => "module_cancelled",
            Self::Internal(_) => "internal",
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized(_) | Self::Forbidden(_))
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Trapped { module, .. } => Some(module),
            _ => None,
        }
    }

    pub fn reason(&self) -> String {
        match self {
            Self::NotFound(message)
            | Self::Invalid(message)
            | Self::Unauthorized(message)
            | Self::Unavailable(message)
            | Self::Transport(message)
            | Self::Timeout(message)
            | Self::Refused(message)
            | Self::Stopped(message)
            | Self::Cancelled(message)
            | Self::Internal(message)
            | Self::Forbidden(message)
            | Self::Trapped { message, .. } => message.clone(),
        }
    }

    pub fn guest_error(&self) -> String {
        match self {
            Self::Unauthorized(msg) => format!("unauthorized: {msg}"),
            Self::Forbidden(msg) => format!("forbidden: {msg}"),
            _ => self.reason(),
        }
    }
}

impl From<String> for KernelError {
    fn from(message: String) -> Self {
        Self::internal(message)
    }
}

impl From<&str> for KernelError {
    fn from(message: &str) -> Self {
        Self::internal(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principal_checks_separate_host_from_shell() {
        assert!(ModuleKey::host("kernel").is_host());
        assert!(!ModuleKey::host("kernel").is_shell());
        assert!(ModuleKey::new("shell/ui").is_shell());
        assert!(!ModuleKey::new("shell/ui").is_host());
        assert!(ModuleAddress::host().is_host());
        assert!(!ModuleAddress::host().is_shell());
        assert!(ModuleAddress::new("shell/ui").is_shell());
        assert!(!ModuleAddress::new("shell/ui").is_host());
    }

    #[test]
    fn auth_and_forbidden_statuses_are_visible_to_callers() {
        let auth = KernelError::Unauthorized("no token".into());
        assert_eq!(auth.code(), "unauthorized");
        assert!(auth.is_unauthorized());
        assert_eq!(auth.guest_error(), "unauthorized: no token");

        let denied = KernelError::Forbidden("denied".into());
        assert_eq!(denied.code(), "forbidden");
        assert!(denied.is_unauthorized());
        assert_eq!(denied.guest_error(), "forbidden: denied");
    }

    #[test]
    fn a_trap_keeps_its_module_as_detail() {
        let err = KernelError::trapped("ride-mod-notes", "boom");
        assert_eq!(err.code(), "module_trapped");
        assert_eq!(err.detail(), Some("ride-mod-notes"));
        assert_eq!(err.reason(), "boom");
    }

    #[test]
    fn reason_is_the_raw_message_without_a_display_prefix() {
        let cases = [
            (KernelError::Unauthorized("no token".into()), "no token"),
            (KernelError::Forbidden("denied".into()), "denied"),
            (
                KernelError::Unavailable("the chain is finished".into()),
                "the chain is finished",
            ),
            (KernelError::trapped("ride-mod-notes", "boom"), "boom"),
        ];
        for (error, expected) in cases {
            assert_eq!(error.reason(), expected);
            assert!(error.to_string().contains(expected));
        }
    }
}
