//! Bridge to `ride-std-agent` (`agent/session/api`) and `ride-std-provider`
//! (`provider/catalog/read`), plus `StorySceneView` projection from `RecordEntry`.

use crate::contract::{
    AgentView, ApiReply, ApiRequest, ApiResponse, CatalogResponse, ContentBlock, CreateRequest,
    ExtStateKey, ExtStateWrite, FieldPatch, GetRequest, PageRead, PostRequest, PublicModel,
    PutRequest, RecordEntry, Role, State, Status,
};
use crate::model::{
    NOVEL_GROUP, NOVEL_STATE_NAMESPACE, NovelChoice, NovelFreeInput, NovelSaveState, SceneRole,
    StorySceneView, clamp_choices, clamp_free_input, fallback_choices, retry_choices,
};
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

const AGENT_API: &str = crate::contract::channels::AGENT_SESSION_API;
const PROVIDER_CATALOG: &str = crate::contract::channels::PROVIDER_CATALOG_READ;
pub(crate) const CONTINUE_STORY_TOOL: &str = "novel_continue_story";
pub(crate) const PRESENT_TURN_TOOL: &str = "novel_present_turn";
const PAGE_LIMIT: u32 = 200;

async fn call_raw<Req: Serialize, Resp: DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Resp, String> {
    let frame = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let answer = bus::request(
        channel.to_string(),
        frame,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(15_000),
            trace_id: None,
        },
    )
    .await?;
    if answer.is_empty() {
        return Err(format!("empty reply from `{channel}`"));
    }
    serde_json::from_slice(&answer).map_err(|err| err.to_string())
}

async fn call_agent(request: &ApiRequest) -> Result<ApiReply, String> {
    match call_raw::<_, ApiResponse>(AGENT_API, request).await? {
        ApiResponse::Ok(reply) => Ok(reply),
        ApiResponse::Err(failure) => Err(failure.message),
    }
}

async fn read_catalog() -> Result<CatalogResponse, String> {
    let bytes = bus::request(
        PROVIDER_CATALOG.to_string(),
        Vec::new(),
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(5_000),
            trace_id: None,
        },
    )
    .await?;
    if bytes.is_empty() {
        return Ok(CatalogResponse { models: Vec::new() });
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub(crate) async fn list_models() -> Result<Vec<PublicModel>, String> {
    Ok(read_catalog().await?.models)
}

fn validate_model_in_catalog(requested: &str, models: &[PublicModel]) -> Result<String, String> {
    let clean = requested.trim();
    if clean.is_empty() {
        return Err("no narrator model selected; please select a model in save settings".into());
    }
    if models.iter().any(|m| m.name == clean) {
        return Ok(clean.to_string());
    }
    if models.is_empty() {
        Err(format!("unknown model `{clean}` (no models configured)"))
    } else {
        let available: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
        Err(format!(
            "unknown model `{clean}` (available: {})",
            available.join(", ")
        ))
    }
}

pub(crate) async fn validate_optional_model(
    requested: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let catalog = read_catalog().await?;
    validate_model_in_catalog(req, &catalog.models).map(Some)
}

pub(crate) async fn ensure_valid_save_model(model: Option<&str>) -> Result<String, String> {
    let catalog = read_catalog().await?;
    let Some(req) = model.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err("no narrator model selected; please select a model in save settings".into());
    };
    validate_model_in_catalog(req, &catalog.models)
}

pub(crate) async fn update_save_agent_config(
    agent_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<AgentView, String> {
    let model_patch = model.map(|m| FieldPatch::Set(m.to_string()));
    let effort_patch = match effort {
        Some(raw) if raw.trim().is_empty() => Some(FieldPatch::Clear),
        Some(raw) => Some(FieldPatch::Set(raw.trim().to_string())),
        None if model.is_some() => Some(FieldPatch::Clear),
        None => None,
    };
    match call_agent(&ApiRequest::Put(PutRequest {
        id: agent_id.to_string(),
        name: None,
        model: model_patch,
        effort: effort_patch,
        description: None,
        avatar: None,
        group: None,
        extra_json: None,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
        _ => Err("unexpected reply from agent put".into()),
    }
}

pub(crate) async fn create_save_agent(
    novel_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<AgentView, String> {
    let extra = serde_json::json!({ "novel_id": novel_id }).to_string();
    match call_agent(&ApiRequest::Create(CreateRequest {
        name: String::new(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        group: Some(NOVEL_GROUP.to_string()),
        extra_json: Some(extra),
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
        _ => Err("unexpected reply from agent create".into()),
    }
}

pub(crate) async fn get_agent(agent_id: &str, open: bool) -> Result<AgentView, String> {
    match call_agent(&ApiRequest::Get(GetRequest {
        id: agent_id.to_string(),
        open,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
        _ => Err("unexpected reply from agent get".into()),
    }
}

pub(crate) async fn delete_agent(agent_id: &str) -> Result<(), String> {
    match call_agent(&ApiRequest::Delete(agent_id.to_string())).await? {
        ApiReply::Deleted(_) => Ok(()),
        _ => Err("unexpected reply from agent delete".into()),
    }
}

pub(crate) async fn interrupt_agent(agent_id: &str) -> Result<(), String> {
    match call_agent(&ApiRequest::Interrupt(agent_id.to_string())).await? {
        ApiReply::Done => Ok(()),
        _ => Err("unexpected reply from agent interrupt".into()),
    }
}

pub(crate) async fn post_user_action(
    agent_id: &str,
    text: String,
    choice_label: Option<&str>,
) -> Result<String, String> {
    let extra_json = Some(match choice_label {
        Some(label) => {
            serde_json::json!({ "source": "novel", "novel_choice_label": label }).to_string()
        }
        None => serde_json::json!({ "source": "novel" }).to_string(),
    });
    match call_agent(&ApiRequest::Post(PostRequest {
        id: agent_id.to_string(),
        content: vec![ContentBlock::Text(text)],
        extra_json,
        notification: false,
    }))
    .await?
    {
        ApiReply::ItemId(id) => Ok(id),
        _ => Err("unexpected reply from agent post".into()),
    }
}

pub(crate) async fn page_records(agent_id: &str) -> Result<Vec<RecordEntry>, String> {
    match call_agent(&ApiRequest::Page(PageRead {
        agent_id: agent_id.to_string(),
        before: None,
        limit: PAGE_LIMIT,
    }))
    .await?
    {
        ApiReply::Records(records) => Ok(records),
        _ => Err("unexpected reply from agent page".into()),
    }
}

pub(crate) async fn read_save_state(agent_id: &str) -> Result<Option<NovelSaveState>, String> {
    match call_agent(&ApiRequest::ExtStateGet(ExtStateKey {
        agent_id: agent_id.to_string(),
        namespace: NOVEL_STATE_NAMESPACE.to_string(),
    }))
    .await?
    {
        ApiReply::Text(Some(raw)) if !raw.trim().is_empty() => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| e.to_string()),
        ApiReply::Text(_) => Ok(None),
        _ => Err("unexpected reply from ext_state_get".into()),
    }
}

pub(crate) async fn write_save_state(agent_id: &str, state: &NovelSaveState) -> Result<(), String> {
    let value_json = serde_json::to_string(state).map_err(|e| e.to_string())?;
    match call_agent(&ApiRequest::ExtStateSet(ExtStateWrite {
        agent_id: agent_id.to_string(),
        namespace: NOVEL_STATE_NAMESPACE.to_string(),
        value_json,
    }))
    .await?
    {
        ApiReply::Done => Ok(()),
        _ => Err("unexpected reply from ext_state_set".into()),
    }
}

pub(crate) fn status_tuple(status: &Status) -> (bool, String, Option<String>) {
    match status {
        Status::Idle => (false, "idle".into(), None),
        Status::Answering => (true, "answering".into(), None),
        Status::Compacting => (true, "compacting".into(), None),
        Status::Interrupted => (false, "interrupted".into(), None),
        Status::Failed(msg) => (false, "failed".into(), Some(msg.clone())),
    }
}

fn extra_choice_label(extra_json: Option<&str>) -> Option<String> {
    let val: Value = serde_json::from_str(extra_json?).ok()?;
    val.get("novel_choice_label")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

/// Counts successful `novel_continue_story` tool calls since the latest
/// `Role::User` message so multi-round pacing stays bounded without adding
/// extra state fields outside the `Conversation` single source of truth.
pub(crate) fn count_continuations_in_current_step(records: &[RecordEntry]) -> usize {
    let mut count = 0;
    for rec in records.iter().rev() {
        match rec.prompt.role {
            Role::User => break,
            Role::ToolResult
                if rec.prompt.content.iter().any(|block| {
                    matches!(
                        block,
                        ContentBlock::ToolResult(tr)
                            if tr.name == CONTINUE_STORY_TOOL && !tr.is_error
                    )
                }) =>
            {
                count += 1;
            }
            _ => {}
        }
    }
    count
}

/// Projects raw `Conversation` rows into clean novel scenes, hiding tool JSON
/// and internal `[time: ...]` annotations from the reader.
pub(crate) fn project_scenes(records: &[RecordEntry]) -> Vec<StorySceneView> {
    let mut out = Vec::new();
    let mut turn_committed = false;
    for rec in records {
        let is_compaction = rec
            .prompt
            .extra_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| v.get("kind").and_then(Value::as_str).map(str::to_string))
            .as_deref()
            == Some("compaction");
        if is_compaction {
            continue;
        }
        match rec.prompt.role {
            Role::User => {
                turn_committed = false;
                let text: String = rec
                    .prompt
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim()
                    .to_string();
                let label = extra_choice_label(rec.prompt.extra_json.as_deref());
                // Skip the synthetic opening bootstrap message so the player starts right in prose.
                if text.starts_with("[开篇指令]") && label.is_none() {
                    continue;
                }
                if !text.is_empty() || label.is_some() {
                    out.push(StorySceneView {
                        id: rec.id.clone(),
                        role: SceneRole::PlayerAction,
                        text: label.clone().unwrap_or(text),
                        choice_label: label,
                        streaming: false,
                    });
                }
            }
            Role::Assistant => {
                if turn_committed {
                    continue;
                }
                let raw_text: String = rec
                    .prompt
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let text = crate::model::sanitize_prose_text(&raw_text);
                if text.is_empty() && rec.state != State::Writing {
                    continue;
                }
                if !text.is_empty()
                    && let Some(prev) = out.last()
                    && prev.role == SceneRole::Narrator
                    && prev.text == text
                {
                    continue;
                }
                out.push(StorySceneView {
                    id: rec.id.clone(),
                    role: SceneRole::Narrator,
                    text,
                    choice_label: None,
                    streaming: rec.state == State::Writing,
                });
            }
            Role::ToolResult => {
                if rec.prompt.content.iter().any(|block| {
                    matches!(
                        block,
                        ContentBlock::ToolResult(tr)
                            if tr.name == PRESENT_TURN_TOOL && !tr.is_error
                    )
                }) {
                    turn_committed = true;
                }
            }
            Role::System => {}
        }
    }
    out
}

/// Resolves converged bottom controls, preventing soft-locks when a narrator
/// turn finishes without calling `novel_present_turn`.
pub(crate) fn resolve_controls(
    state: &NovelSaveState,
    scenes: &[StorySceneView],
    records: &[RecordEntry],
    status: &Status,
) -> (Vec<NovelChoice>, Option<NovelFreeInput>) {
    match status {
        Status::Answering | Status::Compacting => (Vec::new(), None),
        Status::Interrupted | Status::Failed(_) => (retry_choices(), None),
        Status::Idle => {
            if records.is_empty() {
                return (Vec::new(), None);
            }
            let latest_narrator = scenes
                .iter()
                .rev()
                .find(|s| s.role == SceneRole::Narrator)
                .map(|s| s.id.as_str());
            let has_fresh_present = !state.choices.is_empty()
                && latest_narrator.is_some()
                && state.last_presented_turn_id.is_some();
            if has_fresh_present {
                (
                    clamp_choices(state.choices.clone()),
                    clamp_free_input(state.free_input.clone()),
                )
            } else if let Some(recovered) = records
                .iter()
                .rev()
                .filter(|r| r.prompt.role == Role::Assistant)
                .find_map(|r| {
                    let raw: String = r
                        .prompt
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text(t) => Some(t.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    crate::model::extract_inline_present_turn(&raw)
                })
            {
                recovered
            } else {
                (fallback_choices(), None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model(name: &str) -> PublicModel {
        PublicModel {
            name: name.into(),
            provider: "zhipu".into(),
            id: name.into(),
            context_length: Some(128_000),
            max_output_tokens: 8192,
            efforts: Vec::new(),
            compact_effort: None,
            vision: false,
        }
    }

    #[test]
    fn validate_model_in_catalog_requires_exact_match_and_lists_available() {
        let models = vec![sample_model("glm-5.3-flash"), sample_model("glm-5.4")];
        assert_eq!(
            validate_model_in_catalog("glm-5.4", &models).unwrap(),
            "glm-5.4"
        );
        let missing = validate_model_in_catalog("   ", &models).unwrap_err();
        assert!(missing.contains("no narrator model selected"), "{missing}");
        let mismatch = validate_model_in_catalog("GLM-5.3-flash", &models).unwrap_err();
        assert!(
            mismatch.contains("unknown model `GLM-5.3-flash`"),
            "{mismatch}"
        );
        assert!(mismatch.contains("glm-5.3-flash"), "{mismatch}");
        assert!(mismatch.contains("glm-5.4"), "{mismatch}");
        let empty = validate_model_in_catalog("glm-5.4", &[]).unwrap_err();
        assert!(empty.contains("no models configured"), "{empty}");
    }
}
