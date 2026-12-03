//! How a failure reads on this screen: the WIT `client-error` variants with
//! the status and the text a screen shows, and a native kernel failure mapped
//! onto the nearest of them.
use super::bindings::ApiError as ViewApiError;
use super::bindings::ClientError;
use super::bindings::ExternalError;
use ride_kernel::KernelError;
impl ClientError {
    /// The HTTP status a screen should show, derived from the variant the WIT
    /// contract chose. `Other` keeps whatever status its third-party producer
    /// sent rather than inventing one.
    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Unauthorized(_) => Some(401),
            ClientError::Api(err) => Some(err.status),
            ClientError::InvalidRequest(_)
            | ClientError::AgentNameTaken(_)
            | ClientError::UnknownModel(_)
            | ClientError::NoModel(_)
            | ClientError::UnknownRecord(_)
            | ClientError::UnknownCommand(_)
            | ClientError::Usage(_) => Some(400),
            ClientError::AgentBusy(_) => Some(409),
            ClientError::UnknownAgent(_) | ClientError::UnknownAsset(_) => Some(404),
            ClientError::Other(err) => err.status,
            _ => None,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, ClientError::Unauthorized(_))
    }

    /// The message alone, for callers that only report text.
    pub fn message(&self) -> String {
        match self {
            ClientError::Unauthorized(message)
            | ClientError::Transport(message)
            | ClientError::Stream(message)
            | ClientError::Credential(message)
            | ClientError::InvalidUrl(message)
            | ClientError::InvalidRequest(message)
            | ClientError::AgentBusy(message)
            | ClientError::UnknownAgent(message)
            | ClientError::UnknownAsset(message)
            | ClientError::AgentNameTaken(message)
            | ClientError::UnknownModel(message)
            | ClientError::NoModel(message)
            | ClientError::UnknownRecord(message)
            | ClientError::UnknownCommand(message)
            | ClientError::Usage(message)
            | ClientError::Closed(message)
            | ClientError::Uninitialized(message) => message.clone(),
            ClientError::Api(err) => err.message.clone(),
            ClientError::Other(err) => err.message.clone(),
        }
    }
}
/// A native kernel failure is a client failure at the WIT boundary. Known
/// variants map to the client's typed vocabulary; everything else keeps its
/// code, status and detail in `Other` so nothing is silently dropped.
impl From<KernelError> for ClientError {
    fn from(err: KernelError) -> Self {
        if err.is_unauthorized() {
            return ClientError::Unauthorized(err.reason());
        }
        match &err {
            KernelError::Http { status, .. } => ClientError::Api(ViewApiError {
                status: *status,
                message: err.reason(),
            }),
            KernelError::Invalid(_) => ClientError::InvalidRequest(err.reason()),
            KernelError::Transport(_) => ClientError::Transport(err.reason()),
            _ => ClientError::Other(ExternalError {
                code: err.code().into(),
                message: err.reason(),
                status: err.status(),
                detail: err.detail().map(str::to_string),
            }),
        }
    }
}
#[cfg(test)]
mod error_mapping_tests {
    use super::*;

    #[test]
    fn kernel_errors_keep_their_variant_message_status_and_detail() {
        let auth: ClientError = KernelError::Unauthorized("no token".into()).into();
        assert_eq!(auth, ClientError::Unauthorized("no token".into()));
        assert_eq!(auth.message(), "no token");
        assert_eq!(auth.status(), Some(401));
        assert!(auth.is_unauthorized());

        let transport: ClientError = KernelError::Transport("link closed".into()).into();
        assert_eq!(transport, ClientError::Transport("link closed".into()));
        assert_eq!(transport.message(), "link closed");
        assert_eq!(transport.status(), None);

        let api: ClientError = KernelError::Http {
            status: 502,
            message: "bad gateway".into(),
        }
        .into();
        assert_eq!(
            api,
            ClientError::Api(ViewApiError {
                status: 502,
                message: "bad gateway".into(),
            })
        );
        assert_eq!(api.message(), "bad gateway");
        assert_eq!(api.status(), Some(502));

        let invalid: ClientError = KernelError::Invalid("bad id".into()).into();
        assert_eq!(invalid, ClientError::InvalidRequest("bad id".into()));
        assert_eq!(invalid.status(), Some(400));

        let trapped: ClientError = KernelError::trapped("ride-mod-persona", "boom").into();
        assert_eq!(trapped.message(), "boom");
        assert_eq!(trapped.status(), Some(500));
        let ClientError::Other(external) = trapped else {
            panic!("a trap has no client variant; it must keep its code and detail");
        };
        assert_eq!(external.code, "module_trapped");
        assert_eq!(external.detail.as_deref(), Some("ride-mod-persona"));
    }
}
