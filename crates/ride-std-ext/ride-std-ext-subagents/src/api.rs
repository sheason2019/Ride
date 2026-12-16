//! Bus clients for `ride-std::agent::api` and `ride-std::persist::server`.

use crate::ride::kernel::bus::{self, CallOptions, Context};
use crate::ride::std_agent::api::{
    AgentView, ApiReply, ApiRequest, ApiResponse, CreateRequest, GetRequest, PostRequest,
};
use crate::ride::std_agent::events::Status as WireStatus;
use crate::ride::std_persist::types::{
    PageRead, RecordByIdRead, RecordEntry, SearchRead, ServerReply, ServerRequest, ServerResponse,
};
use crate::ride::std_provider::types::ContentBlock;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const AGENT_API: &str = "ride-std::agent::api";
const PERSIST_SERVER: &str = "ride-std::persist::server";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StatusText {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

impl From<WireStatus> for StatusText {
    fn from(status: WireStatus) -> Self {
        match status {
            WireStatus::Idle => Self::Idle,
            WireStatus::Answering => Self::Answering,
            WireStatus::Compacting => Self::Compacting,
            WireStatus::Interrupted => Self::Interrupted,
            WireStatus::Failed(msg) => Self::Failed(msg),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Descendant {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) status: StatusText,
    pub(crate) seen_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

async fn call_raw<Req: Serialize, Resp: DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Resp, String> {
    let frame = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_request(&frame);
    bus::call(
        channel.to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await?;
    let answer = ctx
        .response()
        .ok_or_else(|| format!("nothing answered on `{channel}`"))?;
    serde_json::from_slice(&answer).map_err(|err| err.to_string())
}

async fn call_agent(request: &ApiRequest) -> Result<ApiReply, String> {
    match call_raw::<_, ApiResponse>(AGENT_API, request).await? {
        ApiResponse::Ok(reply) => Ok(reply),
        ApiResponse::Err(failure) => Err(failure.message),
    }
}

async fn call_persist(request: &ServerRequest) -> Result<ServerReply, String> {
    match call_raw::<_, ServerResponse>(PERSIST_SERVER, request).await? {
        ServerResponse::Ok(reply) => Ok(reply),
        ServerResponse::Err(failure) => Err(failure.message),
    }
}

pub(crate) async fn view(id: &str) -> Result<AgentView, String> {
    match call_agent(&ApiRequest::Get(GetRequest {
        id: id.to_string(),
        open: false,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(view),
        _ => Err("the agent answered get with something else".into()),
    }
}

pub(crate) async fn list() -> Result<Vec<AgentView>, String> {
    match call_agent(&ApiRequest::ListAgents).await? {
        ApiReply::Views(views) => Ok(views),
        _ => Err("the agent answered list with something else".into()),
    }
}

pub(crate) async fn create(
    name: &str,
    model: Option<&str>,
    parent_id: &str,
    media_owner: &str,
) -> Result<AgentView, String> {
    match call_agent(&ApiRequest::Create(CreateRequest {
        name: name.to_string(),
        model: model.map(str::to_string),
        effort: None,
        parent_id: Some(parent_id.to_string()),
        media_owner: Some(media_owner.to_string()),
        subagent: true,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(view),
        _ => Err("the agent answered create with something else".into()),
    }
}

pub(crate) async fn post(
    id: &str,
    content: Vec<ContentBlock>,
    extra: serde_json::Map<String, serde_json::Value>,
    notification: bool,
) -> Result<String, String> {
    let extra_json = if extra.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&extra).map_err(|err| err.to_string())?)
    };
    match call_agent(&ApiRequest::Post(PostRequest {
        id: id.to_string(),
        content,
        extra_json,
        notification,
    }))
    .await?
    {
        ApiReply::ItemId(id) => Ok(id),
        _ => Err("the agent answered post with something else".into()),
    }
}

pub(crate) async fn last_answer(agent_id: &str) -> Option<String> {
    match call_persist(&ServerRequest::LastAnswer(agent_id.to_string()))
        .await
        .ok()?
    {
        ServerReply::Text(text) => text,
        _ => None,
    }
}

pub(crate) fn descendants_of(views: &[AgentView], agent_id: &str) -> Vec<Descendant> {
    let mut by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
    for view in views {
        if let Some(parent) = view.meta.parent_id.as_deref() {
            by_parent
                .entry(parent)
                .or_default()
                .push(view.meta.id.as_str());
        }
    }
    let mut ids = Vec::new();
    let mut seen = HashSet::from([agent_id.to_string()]);
    let mut queue = VecDeque::from([agent_id.to_string()]);
    while let Some(parent) = queue.pop_front() {
        if let Some(children) = by_parent.get(parent.as_str()) {
            for &child in children {
                if seen.insert(child.to_string()) {
                    ids.push(child.to_string());
                    queue.push_back(child.to_string());
                }
            }
        }
    }
    let by_id: HashMap<&str, &AgentView> = views.iter().map(|v| (v.meta.id.as_str(), v)).collect();
    ids.into_iter()
        .filter_map(|id| {
            let view = by_id.get(id.as_str())?;
            Some(Descendant {
                agent_id: id,
                name: view.meta.name.clone(),
                status: view.status.clone().into(),
                seen_at: view.seen_at.clone(),
                description: view.meta.description.clone(),
            })
        })
        .collect()
}

pub(crate) async fn descendants(agent_id: &str) -> Result<Vec<Descendant>, String> {
    Ok(descendants_of(&list().await?, agent_id))
}

pub(crate) fn top_agent_id_of(views: &[AgentView], agent_id: &str) -> String {
    let parents: HashMap<&str, Option<&str>> = views
        .iter()
        .map(|v| (v.meta.id.as_str(), v.meta.parent_id.as_deref()))
        .collect();
    let mut id = agent_id.to_string();
    let mut seen = HashSet::new();
    while seen.insert(id.clone()) {
        let Some(Some(parent)) = parents.get(id.as_str()) else {
            break;
        };
        id = (*parent).to_string();
    }
    id
}

pub(crate) async fn history_page(
    agent_id: &str,
    before: Option<Uuid>,
    limit: u32,
) -> Result<Vec<RecordEntry>, String> {
    match call_persist(&ServerRequest::Page(PageRead {
        agent_id: agent_id.to_string(),
        before: before.map(|id| id.to_string()),
        limit,
    }))
    .await?
    {
        ServerReply::Records(records) => Ok(records),
        _ => Err("unexpected persist reply for page".to_string()),
    }
}

pub(crate) async fn history_record(agent_id: &str, record_id: Uuid) -> Result<RecordEntry, String> {
    match call_persist(&ServerRequest::RecordById(RecordByIdRead {
        agent_id: agent_id.to_string(),
        id: record_id.to_string(),
    }))
    .await?
    {
        ServerReply::Entry(Some(entry)) => Ok(entry),
        ServerReply::Entry(None) => Err("record not found".to_string()),
        _ => Err("unexpected persist reply for record".to_string()),
    }
}

pub(crate) async fn search_history(
    agent_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<RecordEntry>, String> {
    match call_persist(&ServerRequest::Search(SearchRead {
        agent_id: agent_id.to_string(),
        query: query.to_string(),
        limit,
    }))
    .await?
    {
        ServerReply::Records(records) => Ok(records),
        _ => Err("unexpected persist reply for search".to_string()),
    }
}
