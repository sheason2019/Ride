//! Bus peer for `ride-std::agent::api`.

use crate::contract::ContentBlock;
use crate::contract::{
    AgentView, ApiReply, ApiRequest, ApiResponse, CreateRequest, FieldPatch, GetRequest, PageRead,
    PostRequest, PutRequest, RecordByIdRead, SearchRead,
};
use crate::contract::{RecordEntry, Status as WireStatus};
use crate::ride::kernel::bus::{self, RequestOptions};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const AGENT_API: &str = crate::contract::channels::AGENT_SESSION_API;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

async fn call_raw<Req: Serialize, Resp: DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Resp, String> {
    let frame = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let answer = bus::request(
        channel.to_string(),
        frame,
        RequestOptions {
            node: bus::RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await?;
    if answer.is_empty() {
        return Err(format!("nothing answered on `{channel}`"));
    }
    serde_json::from_slice(&answer).map_err(|err| err.to_string())
}

#[derive(Debug, Clone)]
pub(crate) struct ApiCallError {
    pub(crate) code: String,
    pub(crate) message: String,
}

impl ApiCallError {
    pub(crate) fn is_model_error(&self) -> bool {
        self.code == "unknown_model" || self.code == "no_model"
    }
}

async fn call_agent_structured(request: &ApiRequest) -> Result<ApiReply, ApiCallError> {
    match call_raw::<_, ApiResponse>(AGENT_API, request).await {
        Ok(ApiResponse::Ok(reply)) => Ok(reply),
        Ok(ApiResponse::Err(failure)) => Err(ApiCallError {
            code: failure.code,
            message: failure.message,
        }),
        Err(message) => Err(ApiCallError {
            code: "transport".into(),
            message,
        }),
    }
}

async fn call_agent(request: &ApiRequest) -> Result<ApiReply, String> {
    call_agent_structured(request).await.map_err(|e| e.message)
}

pub(crate) async fn set_model(id: &str, model: &str) -> Result<AgentView, String> {
    match call_agent(&ApiRequest::Put(PutRequest {
        id: id.to_string(),
        name: None,
        model: Some(FieldPatch::Set(model.to_string())),
        effort: Some(FieldPatch::Clear),
        description: None,
        avatar: None,
        group: None,
        extra_json: None,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
        _ => Err("the agent answered put with something else".into()),
    }
}

pub(crate) async fn view(id: &str) -> Result<AgentView, String> {
    match call_agent(&ApiRequest::Get(GetRequest {
        id: id.to_string(),
        open: false,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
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
    alias: &str,
    model: Option<&str>,
    parent_id: &str,
) -> Result<AgentView, String> {
    let view = match call_agent(&ApiRequest::Create(CreateRequest {
        name: String::new(),
        model: model.map(str::to_string),
        effort: None,
        group: Some(crate::state::SUBAGENT_GROUP.to_string()),
        extra_json: Some(
            serde_json::json!({ "parent_id": parent_id, "subagent_name": alias }).to_string(),
        ),
    }))
    .await?
    {
        ApiReply::View(view) => *view,
        _ => return Err("the agent answered create with something else".into()),
    };
    crate::state::record_relation(&view.meta.id, parent_id, alias);
    Ok(view)
}

pub(crate) async fn delete(id: &str) -> Result<(), String> {
    match call_agent(&ApiRequest::Delete(id.to_string())).await? {
        ApiReply::Deleted(_) => Ok(()),
        _ => Err("the agent answered delete with something else".into()),
    }
}

pub(crate) async fn post_structured(
    id: &str,
    content: Vec<ContentBlock>,
    extra: serde_json::Map<String, serde_json::Value>,
    notification: bool,
) -> Result<String, ApiCallError> {
    let extra_json = if extra.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&extra).map_err(|err| ApiCallError {
            code: "usage".into(),
            message: err.to_string(),
        })?)
    };
    match call_agent_structured(&ApiRequest::Post(PostRequest {
        id: id.to_string(),
        content,
        extra_json,
        notification,
    }))
    .await?
    {
        ApiReply::ItemId(id) => Ok(id),
        _ => Err(ApiCallError {
            code: "transport".into(),
            message: "the agent answered post with something else".into(),
        }),
    }
}

pub(crate) async fn post(
    id: &str,
    content: Vec<ContentBlock>,
    extra: serde_json::Map<String, serde_json::Value>,
    notification: bool,
) -> Result<String, String> {
    post_structured(id, content, extra, notification)
        .await
        .map_err(|e| e.message)
}

pub(crate) async fn last_answer(agent_id: &str) -> Option<String> {
    match call_agent(&ApiRequest::LastAnswer(agent_id.to_string()))
        .await
        .ok()?
    {
        ApiReply::Text(text) => text,
        _ => None,
    }
}

pub(crate) fn descendants_of(views: &[AgentView], agent_id: &str) -> Vec<Descendant> {
    let mut by_parent: HashMap<String, Vec<&str>> = HashMap::new();
    let mut aliases: HashMap<&str, String> = HashMap::new();
    for view in views {
        if let Some(rel) = crate::state::relation_of(view) {
            by_parent
                .entry(rel.parent_id)
                .or_default()
                .push(view.meta.id.as_str());
            aliases.insert(view.meta.id.as_str(), rel.name);
        }
    }
    let mut ids = Vec::new();
    let mut seen = HashSet::from([agent_id.to_string()]);
    let mut queue = VecDeque::from([agent_id.to_string()]);
    while let Some(parent) = queue.pop_front() {
        if let Some(children) = by_parent.get(&parent) {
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
            let name = aliases
                .get(id.as_str())
                .cloned()
                .unwrap_or_else(|| view.meta.name.clone());
            Some(Descendant {
                agent_id: id,
                name,
                status: view.status.clone().into(),
                description: view.meta.description.clone(),
            })
        })
        .collect()
}

pub(crate) async fn descendants(agent_id: &str) -> Result<Vec<Descendant>, String> {
    Ok(descendants_of(&list().await?, agent_id))
}

pub(crate) async fn history_page(
    agent_id: &str,
    before: Option<Uuid>,
    limit: u32,
) -> Result<Vec<RecordEntry>, String> {
    match call_agent(&ApiRequest::Page(PageRead {
        agent_id: agent_id.to_string(),
        before: before.map(|id| id.to_string()),
        limit,
    }))
    .await?
    {
        ApiReply::Records(records) => Ok(records),
        _ => Err("the agent answered page with something else".to_string()),
    }
}

pub(crate) async fn history_record(agent_id: &str, record_id: Uuid) -> Result<RecordEntry, String> {
    match call_agent(&ApiRequest::RecordById(RecordByIdRead {
        agent_id: agent_id.to_string(),
        id: record_id.to_string(),
    }))
    .await?
    {
        ApiReply::Entry(Some(entry)) => Ok(entry),
        ApiReply::Entry(None) => Err("record not found".to_string()),
        _ => Err("the agent answered record with something else".to_string()),
    }
}

pub(crate) async fn search_history(
    agent_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<RecordEntry>, String> {
    match call_agent(&ApiRequest::Search(SearchRead {
        agent_id: agent_id.to_string(),
        query: query.to_string(),
        limit,
    }))
    .await?
    {
        ApiReply::Records(records) => Ok(records),
        _ => Err("the agent answered search with something else".to_string()),
    }
}

pub(crate) async fn watch_task(agent_id: &str, item_id: &str) {
    if let Some(status) = crate::state::take_finished(item_id) {
        post_finish(agent_id, &status).await;
        return;
    }
    crate::state::add_watch(agent_id, item_id);
}

pub(crate) async fn post_finish(agent_id: &str, status: &WireStatus) {
    let Ok(view) = view(agent_id).await else {
        return;
    };
    let Some(rel) = crate::state::relation_of(&view) else {
        return;
    };
    let answer = if matches!(status, WireStatus::Idle) {
        last_answer(agent_id).await
    } else {
        None
    };
    let line = crate::state::ended_line(status, answer.as_deref(), &rel.name);
    let mut extra = serde_json::Map::new();
    let source = format!("agent:{}", rel.name);
    extra.insert("source".into(), serde_json::Value::String(source.clone()));
    extra.insert("kind".into(), serde_json::Value::String("report".into()));
    let _ = post(
        &rel.parent_id,
        vec![
            ContentBlock::Info(format!("[source: {source}] [kind: report]")),
            ContentBlock::Text(line),
        ],
        extra,
        true,
    )
    .await;
}
