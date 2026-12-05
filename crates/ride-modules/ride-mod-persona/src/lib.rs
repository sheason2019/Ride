//! The persona extension. Both original self-state files were moved here:
//! validation, the full `PersonaInput` schema, image picking from the latest
//! user message, and the complete `AgentSelf` HTTP answer. The guest never
//! opens a document or a file — `CORE_EXT_STATE` and `CORE_AGENT_OPS` are the
//! only doors, which is why this bundle needs no dangerous permission.

use crate::ride::std_persist::types::RecordEntry;
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Role, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
};
use crate::ride::std_workspace::ext::{
    AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, ExtHttpRequest, ExtHttpResponse,
    ExtStateKey, ExtStateRequest, ExtStateResponse, ExtStateWrite, HistoryOpsRequest,
    HistoryOpsResponse, InstructionRequest, InstructionResponse, InstructionSection,
    ReadHistoryPageOp, ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest,
    ToolExecuteResponse,
};
use schemars::JsonSchema;
use serde::Deserialize;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:mod-persona/persona-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct PersonaComponent;

/// One agent's self-definition as this bundle keeps it in the conversation's
/// `persona` namespace. The field names are the JSON the client reads.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PersonaState {
    pub text: String,
    pub updated_at: String,
}

/// The `GET /api/agents/<id>/self` answer: the public profile and the persona,
/// in the exact snake_case shape the client's `agent-self` record parses.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentSelf {
    pub agent_id: String,
    pub name: String,
    pub description: Option<String>,
    pub avatar: Option<String>,
    pub persona: Option<PersonaState>,
}

impl exports::ride::kernel::ride_network_guest::Guest for PersonaComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::instruction" => instruction(ctx).await,
            "ride-std::ext::tool-catalog" => catalog(ctx).await,
            "ride-std::ext::tool-execute" => execute(ctx).await,
            "ride-std::ext::http" => http(ctx).await,
            other => Err(format!("ride-mod-persona does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for PersonaComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(PersonaComponent);

const PERSONA_CHARS: usize = 4000;
const PERSONA_TOOL: &str = "persona";
const LATEST_IMAGES_PAGE: u32 = 50;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PersonaInput {
    /// 你公开使用的名字。
    #[serde(default)]
    name: Option<String>,
    /// 公开的简短工作简介。
    #[serde(default)]
    description: Option<String>,
    /// 你想成为谁：身份、说话方式、看重的事、边界，以及你想和用户保持的关系。完整替换旧版本。
    #[serde(default)]
    text: Option<String>,
    /// 最近一条带图片的用户消息中的图片索引（从 0 开始），设为你的展示头像。
    #[serde(default)]
    avatar: Option<usize>,
    /// 一个 `asset:<相对路径>` 句柄，设为你的展示头像。
    #[serde(default)]
    avatar_asset: Option<String>,
}

const DESCRIPTION: &str = "获取或更新你对自己的定义。`name`/`description` 是公开名字与\
    简介，`text` 是完整人设（身份、说话方式、价值观、边界、与用户的关系），`avatar`/\
    `avatar_asset` 用最近用户图片的索引或 `asset:<路径>` 设置展示头像（1:1 脸部特写）。传入\
    字段会更新，未传保持不变；返回当前资料、人设与头像。名字、简介和头像全局；人设随分支。";

/// Controlled core channels this bundle calls.
const CORE_AGENT_OPS: &str = "ride-std::core::agent-ops";
const CORE_EXT_STATE: &str = "ride-std::core::ext-state";
const CORE_HISTORY: &str = "ride-std::core::history";

/// One controlled request/response over a core channel.
async fn call(channel: &str, request: serde_json::Value) -> Result<serde_json::Value, String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let ctx = Context::new();
    let frame = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    ctx.set_value("request", frame.as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string()),
        None => Ok(serde_json::Value::Null),
    }
}

fn given(field: Option<String>) -> Option<String> {
    field
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

async fn persona_of(agent_id: &str) -> Option<PersonaState> {
    let raw = call(
        CORE_EXT_STATE,
        serde_json::to_value(ExtStateRequest::Get(ExtStateKey {
            agent_id: agent_id.to_string(),
            namespace: "persona".into(),
        }))
        .ok()?,
    )
    .await
    .ok()?;
    let answer: ExtStateResponse = serde_json::from_value(raw).ok()?;
    answer
        .value_json
        .and_then(|text| serde_json::from_str(&text).ok())
}

async fn profile(agent_id: &str) -> Result<serde_json::Value, String> {
    let raw = call(
        CORE_AGENT_OPS,
        serde_json::to_value(AgentOpsRequest::AgentProfileGet(agent_id.to_string()))
            .map_err(|err| err.to_string())?,
    )
    .await?;
    let answer: AgentOpsResponse = serde_json::from_value(raw).map_err(|err| err.to_string())?;
    match answer.value_json {
        Some(text) => serde_json::from_str(&text).map_err(|err| err.to_string()),
        None => Ok(serde_json::Value::Null),
    }
}

async fn agent_self(agent_id: &str) -> Result<AgentSelf, String> {
    let profile = profile(agent_id).await?;
    Ok(AgentSelf {
        agent_id: agent_id.to_string(),
        name: profile
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        description: profile
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        avatar: profile
            .get("avatar")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        persona: persona_of(agent_id).await,
    })
}

/// The image URLs of the most recent user message that carried any, as the
/// original tool read them — newest page first.
async fn latest_images(agent_id: &str) -> Result<Vec<String>, String> {
    let raw = call(
        CORE_HISTORY,
        serde_json::to_value(HistoryOpsRequest::ReadPage(ReadHistoryPageOp {
            agent_id: agent_id.to_string(),
            before: None,
            limit: LATEST_IMAGES_PAGE,
        }))
        .map_err(|err| err.to_string())?,
    )
    .await?;
    let answer: HistoryOpsResponse = serde_json::from_value(raw).map_err(|err| err.to_string())?;
    let rows: Vec<RecordEntry> = answer
        .value_json
        .map(|text| serde_json::from_str(&text).map_err(|err| err.to_string()))
        .transpose()?
        .unwrap_or_default();
    Ok(images_from_rows(rows))
}

/// The pure part of the picker, kept separate so the wire shape can be
/// exercised without a host bus.
fn images_from_rows(rows: Vec<RecordEntry>) -> Vec<String> {
    for entry in rows.into_iter().rev() {
        let prompt = entry.prompt;
        if prompt.role != Role::User {
            continue;
        }
        let extra: std::collections::BTreeMap<String, serde_json::Value> = prompt
            .extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default();
        if extra.is_empty()
            || matches!(
                extra.get("kind").and_then(serde_json::Value::as_str),
                Some("compaction" | "notice")
            )
        {
            continue;
        }
        let images: Vec<String> = prompt.content.iter().filter_map(image_url).collect();
        if !images.is_empty() {
            return images;
        }
    }
    Vec::new()
}

fn image_url(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Image(ImageSource::Base64(image)) => {
            Some(format!("data:{};base64,{}", image.media_type, image.data))
        }
        ContentBlock::Image(ImageSource::Url(url)) => Some(url.clone()),
        _ => None,
    }
}

async fn set_avatar(agent_id: &str, input: &PersonaInput) -> Result<Option<String>, String> {
    match (given(input.avatar_asset.clone()), input.avatar) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err("persona takes one of avatar or avatar_asset".into()),
        (Some(asset), None) => {
            let relative = asset.strip_prefix("asset:").unwrap_or("").trim();
            if relative.is_empty() {
                return Err("an avatar must be an `asset:<path>` handle".into());
            }
            set_profile(agent_id, serde_json::json!({ "avatar": asset }), None).await?;
            Ok(Some(asset))
        }
        (None, Some(index)) => {
            let images = latest_images(agent_id).await?;
            if images.is_empty() {
                return Err("the user has not sent an image to attach".into());
            }
            let url = images.get(index).cloned().ok_or_else(|| {
                format!(
                    "image index {index} is out of range: the latest image message has {} image(s)",
                    images.len()
                )
            })?;
            set_profile(agent_id, serde_json::json!({}), Some(url)).await?;
            // The core writes the bytes and fills in the returned handle.
            let current = profile(agent_id).await?;
            Ok(current
                .get("avatar")
                .and_then(|v| v.as_str())
                .map(str::to_string))
        }
    }
}

async fn set_profile(
    agent_id: &str,
    fields: serde_json::Value,
    avatar_image: Option<String>,
) -> Result<(), String> {
    let request = AgentOpsRequest::AgentProfileSet(AgentProfileSetOp {
        agent_id: agent_id.to_string(),
        profile_json: serde_json::to_string(&fields).map_err(|err| err.to_string())?,
        avatar_image,
    });
    call(
        CORE_AGENT_OPS,
        serde_json::to_value(request).map_err(|e| e.to_string())?,
    )
    .await?;
    Ok(())
}

async fn set_persona(agent_id: &str, text: &str) -> Result<PersonaState, String> {
    let text = given(Some(text.to_string())).ok_or("persona cannot be empty")?;
    if text.chars().count() > PERSONA_CHARS {
        return Err(format!(
            "persona must be at most {PERSONA_CHARS} characters"
        ));
    }
    let state = PersonaState {
        text,
        updated_at: chrono::Utc::now().to_rfc3339(),
    };
    let value_json = serde_json::to_string(&state).map_err(|err| err.to_string())?;
    call(
        CORE_EXT_STATE,
        serde_json::to_value(ExtStateRequest::Set(ExtStateWrite {
            agent_id: agent_id.to_string(),
            namespace: "persona".into(),
            value_json,
        }))
        .map_err(|err| err.to_string())?,
    )
    .await?;
    Ok(state)
}

fn persona_spec() -> ToolSpec {
    let schema = schemars::schema_for!(PersonaInput);
    ToolSpec {
        name: PERSONA_TOOL.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).expect("a JSON schema is serializable"),
        display: Some(ToolDisplayMeta {
            verb: Some("persona".into()),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

async fn instruction(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: InstructionRequest =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.subagent {
        return ctx.next().await;
    }
    let text = persona_of(&request.agent_id).await.map(|state| state.text);
    ctx.next().await?;
    let mut response: InstructionResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => InstructionResponse {
            sections: Vec::new(),
        },
    };
    if let Some(text) = text {
        response.sections.push(InstructionSection {
            id: "persona".into(),
            priority: 10,
            content: format!("## 你的自我定义\n{text}"),
        });
    }
    let wire_bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", wire_bytes.as_slice());
    Ok(())
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ToolCatalogRequest =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.subagent {
        // A subagent designs no self, so it gets no persona tool: the catalog
        // passes through untouched.
        return ctx.next().await;
    }
    ctx.next().await?;
    contribute(ctx, persona_spec()).await
}

/// Add `spec` to the catalog the listeners after this one left, and write it
/// back: a tool already in it is not added twice.
async fn contribute(
    ctx: &crate::ride::kernel::ride_network_host::Context,
    spec: ToolSpec,
) -> Result<(), String> {
    let mut response: ToolCatalogResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => ToolCatalogResponse { specs: Vec::new() },
    };
    if !response.specs.iter().any(|held| held.name == spec.name) {
        response.specs.push(spec);
    }
    let wire_bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", wire_bytes.as_slice());
    Ok(())
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ToolExecuteRequest =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.tool_name != PERSONA_TOOL {
        // Not ours: the next listener owns it.
        return ctx.next().await;
    }
    let (text, is_error) = match serde_json::from_str::<PersonaInput>(&request.arguments_json) {
        Err(err) => (format!("invalid persona arguments: {err}"), true),
        Ok(input) => {
            let agent_id = request.agent_id.clone();
            let result: Result<AgentSelf, String> = async {
                let avatar = set_avatar(&agent_id, &input).await?;
                let mut fields = serde_json::Map::new();
                if let Some(name) = given(input.name) {
                    fields.insert("name".into(), serde_json::Value::String(name));
                }
                if let Some(description) = given(input.description) {
                    fields.insert("description".into(), serde_json::Value::String(description));
                }
                if !fields.is_empty() {
                    set_profile(&agent_id, serde_json::Value::Object(fields), None).await?;
                }
                let persona = match given(input.text) {
                    Some(text) => Some(set_persona(&agent_id, &text).await?),
                    None => None,
                };
                let mut current = agent_self(&agent_id).await?;
                if let Some(avatar) = avatar {
                    current.avatar = Some(avatar);
                }
                if let Some(persona) = persona {
                    current.persona = Some(persona);
                }
                Ok(current)
            }
            .await;
            match result {
                Ok(current) => {
                    // `content_json` is a Vec<ContentBlock> on the wire, never a bare
                    // object: the workspace decodes it before folding it into history.
                    let text = serde_json::to_string(&current).map_err(|e| e.to_string())?;
                    (text, false)
                }
                Err(err) => (err, true),
            }
        }
    };
    let response = ToolExecuteResponse {
        content_json: serde_json::to_string(&vec![ContentBlock::Text(text)])
            .map_err(|e| e.to_string())?,
        is_error,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn http(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.module != "persona"
        || !request.method.eq_ignore_ascii_case("GET")
        || !request.path.starts_with("/agents/")
        || !request.path.ends_with("/self")
    {
        // Not this bundle's route: let the next extension try.
        return ctx.next().await;
    }
    let id = request.path[8..request.path.len() - 5].trim_matches('/');
    let answer = agent_self(id).await;
    let status = if answer.is_ok() { 200 } else { 404 };
    let body = match answer {
        Ok(current) => serde_json::to_vec(&current).map_err(|err| err.to_string())?,
        Err(err) => serde_json::to_vec(&serde_json::json!({ "error": err }))
            .map_err(|err| err.to_string())?,
    };
    let response = ExtHttpResponse {
        status,
        content_type: "application/json".into(),
        body,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_persist::types::State;
    use crate::ride::std_provider::types::Prompt;

    #[test]
    fn images_are_read_from_a_typed_history_entry() {
        let rows = vec![RecordEntry {
            id: "01900000-0000-7000-8000-000000000001".into(),
            parent_id: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            prompt: Prompt {
                role: Role::User,
                content: vec![
                    ContentBlock::Text("look at this".into()),
                    ContentBlock::Image(ImageSource::Url("asset:images/a.png".into())),
                ],
                extra_json: Some("{\"source\":\"web\"}".into()),
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }];
        assert_eq!(images_from_rows(rows), vec!["asset:images/a.png"]);
    }
}
