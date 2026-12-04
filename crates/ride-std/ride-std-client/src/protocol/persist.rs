//! The persistence module's WIT-defined contract (`ride:std-persist/types`)
//! and the client bus helper on `ride-std::persist::client`.

pub(crate) use crate::ride::std_persist::types::{
    ClientReply, ClientRequest, ClientResponse, Failure as PersistFailure, InboxEntry, MovedEvent,
    Notice, PersistEvent, Prompt, RecordEntry as Record, RowsRequest, State,
    Status as PersistStatus, SyncFailedEvent,
};

use crate::client::api_error::ApiError;
use crate::protocol::types_ext::Extra;
use crate::protocol::wire::Failure;
use std::sync::LazyLock;

/// The channel a client asks its cached documents on.
pub(crate) const CLIENT_CHANNEL: &str = "ride-std::persist::client";
/// What a client is told when a document moved without it writing.
pub(crate) const EVENT_CHANNEL: &str = "ride-std::persist::event";

impl Record {
    /// The channel-specific context the record's prompt carries, if any.
    pub(crate) fn extra(&self) -> Extra {
        match &self.prompt {
            Prompt::Provider(prompt) => prompt.extra(),
            _ => Extra::new(),
        }
    }
}

impl PersistStatus {
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self, Self::Answering | Self::Compacting)
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Answering => "answering",
            Self::Compacting => "compacting",
            Self::Interrupted => "interrupted",
            Self::Failed(_) => "failed",
        }
    }
}

pub(crate) fn to_wire_failure(failure: PersistFailure) -> Failure {
    Failure {
        code: failure.code,
        message: failure.message,
        status: failure.status,
        detail: failure.detail,
    }
}

/// The cache root the module was last pointed at, and the root it is ready for.
static ROOT: LazyLock<std::sync::Mutex<Option<String>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));
static READY: LazyLock<tokio::sync::Mutex<Option<String>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));

/// Points the module at this daemon's cache root. The first request that needs
/// a cache opens it there; the root a previous daemon was opened at is not
/// one this side keeps writing to.
pub(crate) fn point_at(cache_root: String) {
    *ROOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(cache_root);
}

/// One request of this module, answered with the reply its own variant asks
/// for. The cache is opened before the first request that needs it, and only
/// once per root.
pub(crate) async fn call(request: &ClientRequest) -> Result<ClientReply, ApiError> {
    ready().await?;
    ask(request).await
}

async fn ready() -> Result<(), ApiError> {
    let mut opened = READY.lock().await;
    let root = ROOT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| ApiError::Other("the client has no cache root yet".into()))?;
    if opened.as_deref() == Some(root.as_str()) {
        return Ok(());
    }
    ask(&ClientRequest::Init(root.clone())).await?;
    *opened = Some(root);
    Ok(())
}

/// One request on the client channel: its bytes under `request`, its typed
/// `ClientResponse` read back from `response`, and a refusal decoded into `ApiError`.
async fn ask(request: &ClientRequest) -> Result<ClientReply, ApiError> {
    let frame = serde_json::to_vec(request)?;
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ctx.set_value("request", &frame);
    crate::ride::kernel::ride_network_host::emit(CLIENT_CHANNEL.to_string(), &ctx)
        .await
        .map_err(ApiError::Other)?;
    let raw = ctx
        .get_value("response")
        .ok_or_else(|| ApiError::Other("nothing answered on the persistence channel".into()))?;
    match serde_json::from_slice::<ClientResponse>(&raw)? {
        ClientResponse::Ok(reply) => Ok(reply),
        ClientResponse::Err(failure) => Err(ApiError::from(to_wire_failure(failure))),
    }
}
