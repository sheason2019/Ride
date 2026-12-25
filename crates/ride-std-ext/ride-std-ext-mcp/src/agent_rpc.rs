//! Bus RPC helper for `ride-std::agent::api`.

use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::ride::std_agent::api::{AgentView, ApiReply, ApiRequest, ApiResponse, PostRequest};

const AGENT_API: &str = "ghcr.io/sheason2019/ride-std-agent#api";

async fn call_agent(req: &ApiRequest) -> Result<ApiReply, String> {
    let frame = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let raw = bus::request(
        AGENT_API.to_string(),
        frame,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await?;
    if raw.is_empty() {
        return Err(format!("channel `{AGENT_API}` wrote no response"));
    }
    match serde_json::from_slice::<ApiResponse>(&raw).map_err(|e| e.to_string())? {
        ApiResponse::Ok(reply) => Ok(reply),
        ApiResponse::Err(failure) => Err(failure.message),
    }
}

pub(crate) async fn post_to_agent(request: PostRequest) -> Result<String, String> {
    match call_agent(&ApiRequest::Post(request)).await? {
        ApiReply::ItemId(id) => Ok(id),
        _ => Err(format!("unexpected reply from `{AGENT_API}`")),
    }
}

pub(crate) async fn history_last_answer(agent_id: &str) -> Option<String> {
    match call_agent(&ApiRequest::LastAnswer(agent_id.to_string()))
        .await
        .ok()?
    {
        ApiReply::Text(text) => text,
        _ => None,
    }
}

pub(crate) async fn resolve_agent_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("subscriber must not be empty".into());
    }
    let views: Vec<AgentView> = match call_agent(&ApiRequest::ListAgents).await? {
        ApiReply::Views(views) => views,
        _ => return Err(format!("unexpected reply from `{AGENT_API}`")),
    };
    views
        .iter()
        .find(|v| v.meta.id == trimmed)
        .or_else(|| views.iter().find(|v| v.meta.name == trimmed))
        .map(|v| v.meta.id.clone())
        .ok_or_else(|| format!("agent `{trimmed}` not found"))
}
