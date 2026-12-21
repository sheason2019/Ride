//! The kernel's own error type.
//!
//! The generic bus speaks `result<_, string>`; this enum belongs to the
//! kernel's native side, where a caller needs to tell an auth refusal from a
//! trap or an HTTP status without reading a second channel. It is the single
//! place that decides the stable `code`, HTTP `status` and `detail` a caller
//! sees, so `transport.rs`, the CLI and the client bindings cannot drift.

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
    /// The refusal for something this side could not spell or serialize.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    /// The refusal for a request that is not well formed.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    /// The refusal for a target no module handles.
    pub fn not_found(target: impl AsRef<str>) -> Self {
        Self::NotFound(format!("no module handles `{}`", target.as_ref()))
    }

    /// The refusal for a guest that trapped while running a call.
    pub fn trapped(module: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Trapped {
            module: module.into(),
            message: message.into(),
        }
    }

    /// The stable code a caller sees on the wire.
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

    /// The HTTP status this failure carries, when it has one.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Invalid(_) => Some(400),
            Self::Unauthorized(_) => Some(401),
            Self::Forbidden(_) => Some(403),
            Self::NotFound(_) => Some(404),
            Self::Trapped { .. } => Some(500),
            _ => None,
        }
    }

    /// Whether this refusal means the caller must stop asking for a secret.
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized(_) | Self::Forbidden(_))
    }

    /// The module a trapped failure came from, when it names one.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Trapped { module, .. } => Some(module),
            _ => None,
        }
    }

    /// The message alone, for callers that only report text.
    ///
    /// `Display` adds a human-readable prefix; this is the original message
    /// the producer wrote, which is what wire frames and tests compare.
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

    /// Formats errors for WASM guest bus calls while preserving auth status prefixes.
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
    fn auth_and_forbidden_statuses_are_visible_to_callers() {
        let auth = KernelError::Unauthorized("no token".into());
        assert_eq!(auth.code(), "unauthorized");
        assert_eq!(auth.status(), Some(401));
        assert!(auth.is_unauthorized());
        assert_eq!(auth.guest_error(), "unauthorized: no token");

        let denied = KernelError::Forbidden("denied".into());
        assert_eq!(denied.code(), "forbidden");
        assert_eq!(denied.status(), Some(403));
        assert!(denied.is_unauthorized());
        assert_eq!(denied.guest_error(), "forbidden: denied");
    }

    #[test]
    fn a_trap_keeps_its_module_as_detail() {
        let err = KernelError::trapped("ride-mod-persona", "boom");
        assert_eq!(err.code(), "module_trapped");
        assert_eq!(err.detail(), Some("ride-mod-persona"));
        assert_eq!(err.status(), Some(500));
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
            (KernelError::trapped("ride-mod-persona", "boom"), "boom"),
        ];
        for (error, expected) in cases {
            assert_eq!(error.reason(), expected);
            // Display is allowed to be more verbose; reason must not be.
            assert!(error.to_string().contains(expected));
        }
    }
}
