//! The WIT-defined `ride:std-agent/api` contract carried on `ride-std::agent::api`,
//! `ride-std::agent::changed`, and `ride-std::workspace::providers`.

pub(crate) use crate::ride::std_agent::api::{
    AgentChangedEvent, AgentMeta, AgentView as WireAgentView, ApiReply, ApiRequest, ApiResponse,
    FieldPatch, ProvidersResponse, PutRequest,
};
use crate::store::StoreError;

mod server;

pub(crate) use server::{announce, fetch_providers, handle, handle_agent_ops};

/// The channel the workspace asks this module on.
pub(crate) const API: &str = "ride-std::agent::api";
/// Controlled agent operations channel answered directly by `ride-std-agent`.
pub(crate) const CORE_AGENT_OPS: &str = "ride-std::core::agent-ops";
/// The channel this module names when an agent it holds has moved.
pub(crate) const CHANGED: &str = "ride-std::agent::changed";
/// Where this module reads the providers the workspace owns before anything
/// pushed them.
pub(crate) const PROVIDERS: &str = "ride-std::workspace::providers";

/// What a request is refused with: the code a caller switches on and the HTTP
/// status it becomes. Uses the shared WIT `Failure` record.
pub(crate) type ApiFailure = crate::ride::std_persist::types::Failure;

impl ApiFailure {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: Some(status),
            detail: None,
        }
    }

    /// The HTTP status a store refusal becomes, and the word a screen switches
    /// on. The vocabulary is the same one the gateway served directly before
    /// this channel existed, so no screen changes.
    pub(crate) fn from_store(err: &StoreError) -> Self {
        let (code, status) = match err {
            StoreError::UnknownAgent { .. } => ("unknown_agent", 404),
            StoreError::AgentNameTaken { .. } => ("agent_name_taken", 409),
            StoreError::UnknownModel { .. } => ("unknown_model", 400),
            StoreError::NoModel { .. } => ("no_model", 400),
            StoreError::Usage { .. } => ("usage", 400),
            StoreError::Corrupt(_) => ("corrupt", 500),
            StoreError::Io(_) => ("io", 500),
            StoreError::Json(_) => ("json", 500),
            StoreError::Agent(_) => ("agent", 500),
            StoreError::Persist { code, .. } => (code.as_str(), 500),
            StoreError::Bus(_) => ("bus", 500),
        };
        Self::new(code, err.to_string(), status)
    }
}

pub(crate) fn ok_response(reply: ApiReply) -> Vec<u8> {
    serde_json::to_vec(&ApiResponse::Ok(reply)).unwrap_or_default()
}

pub(crate) fn err_response(failure: ApiFailure) -> Vec<u8> {
    serde_json::to_vec(&ApiResponse::Err(failure)).unwrap_or_default()
}

pub(crate) fn wire_view(view: crate::doc::status::AgentView) -> WireAgentView {
    let meta = view.meta;
    WireAgentView {
        meta: AgentMeta {
            id: meta.id,
            name: meta.name,
            model: meta.model,
            effort: meta.effort,
            created_at: meta.created_at.to_rfc3339(),
            parent_id: meta.parent_id,
            description: meta.description,
            avatar: meta.avatar,
            media_owner: meta.media_owner,
            subagent: meta.subagent,
            cached_spent: meta.cached_spent,
            last_active_at: meta.last_active_at,
        },
        status: crate::persist::status_to_wire(&view.status),
        seen_at: view.seen_at.to_rfc3339(),
        spent: view.spent,
        context: view.context,
        is_open: view.is_open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_request_put_round_trips_field_patch() {
        let req = ApiRequest::Put(PutRequest {
            id: "agent-1".into(),
            name: Some("Alice".into()),
            model: Some(FieldPatch::Set("small".into())),
            effort: Some(FieldPatch::Clear),
            description: None,
            avatar: Some(FieldPatch::Set("asset:avatars/a.png".into())),
            avatar_data_url: None,
            media_owner: Some(FieldPatch::Clear),
            subagent: Some(true),
        });
        let raw = serde_json::to_vec(&req).expect("put serializes");
        let parsed: ApiRequest = serde_json::from_slice(&raw).expect("put parses");
        assert_eq!(parsed, req);
    }

    #[test]
    fn api_response_ok_and_err_round_trip() {
        let deleted = ApiResponse::Ok(ApiReply::Deleted(vec!["child".into(), "root".into()]));
        let raw = serde_json::to_vec(&deleted).expect("reply serializes");
        assert_eq!(
            serde_json::from_slice::<ApiResponse>(&raw).unwrap(),
            deleted
        );

        let err = ApiResponse::Err(ApiFailure::new("unknown_agent", "missing", 404));
        let raw = serde_json::to_vec(&err).expect("failure serializes");
        assert_eq!(serde_json::from_slice::<ApiResponse>(&raw).unwrap(), err);
    }
}
