//! How a failure reads on this screen: the text of the WIT `client-error`
//! variants, and a native kernel failure mapped onto the nearest of them.
use super::bindings::ApiError as ViewApiError;
use super::bindings::ClientError;
use super::bindings::ExternalError;
use ride_kernel::KernelError;
impl ClientError {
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
