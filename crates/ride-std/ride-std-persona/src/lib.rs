//! The persona extension: validation, `PersonaInput` schema, image picking
//! from the latest user message, and the `AgentSelf` HTTP answer. State lives
//! in `ride-std-workspace` (`ride-std::agent::api`) and `ride-std-persist`
//! (`CORE_EXT_STATE` / `PERSIST_SERVER`), keeping this module zero-permission.

mod tui;

use crate::ride::kernel::bus::{self, Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::api::{
    AgentView, ApiReply, ApiRequest, ApiResponse, FieldPatch, GetRequest, PutRequest,
};
use crate::ride::std_persist::types::{
    ExtStateKey, ExtStateRequest, ExtStateResponse, ExtStateWrite, PageRead, RecordEntry,
    ServerReply, ServerRequest, ServerResponse,
};
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Role, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
};
use crate::ride::std_workspace::ext::{
    ExtHttpRequest, ExtHttpResponse, InstructionRequest, InstructionResponse, InstructionSection,
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};
use crate::ride::tauri::host as tauri_host;
use crate::ride::tauri::types::{
    I18nEntry, RenderMode, RoutePlacement, RouteSpec, SlotSpec, TrustLevel,
};
use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-persona/persona-guest@0.1.0",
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

/// The `GET /agents/<id>/self` answer: the public profile and the persona,
/// served on `ride-std::ext::http` (`module = "persona"`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentSelf {
    pub agent_id: String,
    pub name: String,
    pub description: Option<String>,
    pub avatar: Option<String>,
    pub persona: Option<PersonaState>,
}

const PERSONA_CHANNELS: [&str; 6] = [
    "ride-std::ext::instruction",
    "ride-std::ext::tool-catalog",
    "ride-std::ext::tool-execute",
    "ride-std::ext::http",
    "kernel::ext_http",
    "kernel::module_rpc",
];

impl exports::ride::kernel::module_guest::Guest for PersonaComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        match ctx.node_info().role {
            NodeRole::Center => {
                for ch in PERSONA_CHANNELS {
                    let mut sub = ctx.subscribe(ch.to_string()).await?;
                    spawn_local(async move {
                        while let Some(c) = sub.next().await {
                            spawn_local(async move {
                                let res = match ch {
                                    "ride-std::ext::instruction" => instruction(&c).await,
                                    "ride-std::ext::tool-catalog" => catalog(&c).await,
                                    "ride-std::ext::tool-execute" => execute(&c).await,
                                    "ride-std::ext::http" => http(&c, false).await,
                                    "kernel::ext_http" => http(&c, true).await,
                                    "kernel::module_rpc" => rpc(&c).await,
                                    other => Err(format!(
                                        "ride-std-persona does not listen on `{other}`"
                                    )),
                                };
                                match res {
                                    Ok(()) => c.finish(),
                                    Err(err) => c.fail(&err),
                                }
                            });
                        }
                    });
                }
                ctx.ready();
                ctx.wait_teardown().await;
                Ok(())
            }
            NodeRole::Peer => {
                let has_tauri = ctx.has_extension("ride:tauri@0.2.0");
                let has_ratatui = ctx.has_extension("ride:ratatui@0.2.0");
                if !has_tauri && !has_ratatui {
                    return Ok(());
                }
                if has_tauri {
                    let zh = vec![I18nEntry {
                        lang: "zh".into(),
                        text: "人设".into(),
                    }];
                    tauri_host::register_route(&RouteSpec {
                        path: "/persona".into(),
                        title: "Persona".into(),
                        title_i18n: zh.clone(),
                        placement: RoutePlacement::Hidden,
                        icon: Some("user".into()),
                        order: 0,
                        is_default: false,
                        entry: "entry.js".into(),
                        mode: RenderMode::Esm,
                        trust: TrustLevel::Trusted,
                    })?;
                    tauri_host::register_slot(&SlotSpec {
                        slot_id: "ride-std.chat.action".into(),
                        title: "Persona".into(),
                        title_i18n: zh,
                        icon: Some("user".into()),
                        route: "/persona".into(),
                        order: 10,
                    })?;
                    tauri_host::register_topics(&["ride-std.active-agent".into()])?;
                }
                if has_ratatui {
                    tui::mount_ratatui().await?;
                }
                ctx.ready();
                ctx.wait_teardown().await;
                Ok(())
            }
        }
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
const AGENT_API: &str = "ride-std::agent::api";
const CORE_EXT_STATE: &str = "ride-std::core::ext-state";
const PERSIST_SERVER: &str = "ride-std::persist::server";

/// One typed request/response round-trip over a core bus channel.
async fn call_raw<Req: serde::Serialize, Resp: DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Resp, String> {
    let ctx = Context::new();
    let frame = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    ctx.set_value("request", frame.as_slice());
    bus::emit(channel.to_string(), &ctx).await?;
    let answer = ctx
        .get_value("response")
        .ok_or_else(|| format!("nothing answered on `{channel}`"))?;
    serde_json::from_slice(&answer).map_err(|err| err.to_string())
}

async fn call_agent(request: &ApiRequest) -> Result<AgentView, String> {
    match call_raw::<_, ApiResponse>(AGENT_API, request).await? {
        ApiResponse::Ok(ApiReply::View(view)) => Ok(view),
        ApiResponse::Ok(_) => Err("unexpected reply from ride-std::agent::api".into()),
        ApiResponse::Err(failure) => Err(failure.message),
    }
}

fn given(field: Option<String>) -> Option<String> {
    field
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

async fn persona_of(agent_id: &str) -> Option<PersonaState> {
    let answer: ExtStateResponse = call_raw(
        CORE_EXT_STATE,
        &ExtStateRequest::Get(ExtStateKey {
            agent_id: agent_id.to_string(),
            namespace: "persona".into(),
        }),
    )
    .await
    .ok()?;
    answer
        .value_json
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn agent_self_from(view: AgentView, persona: Option<PersonaState>) -> AgentSelf {
    AgentSelf {
        agent_id: view.meta.id,
        name: view.meta.name,
        description: view.meta.description,
        avatar: view.meta.avatar,
        persona,
    }
}

async fn agent_self(agent_id: &str) -> Result<AgentSelf, String> {
    let view = call_agent(&ApiRequest::Get(GetRequest {
        id: agent_id.to_string(),
        open: false,
    }))
    .await?;
    Ok(agent_self_from(view, persona_of(agent_id).await))
}

/// The image URLs of the most recent user message that carried any, as the
/// original tool read them — newest page first.
async fn latest_images(agent_id: &str) -> Result<Vec<String>, String> {
    let reply = match call_raw::<_, ServerResponse>(
        PERSIST_SERVER,
        &ServerRequest::Page(PageRead {
            agent_id: agent_id.to_string(),
            before: None,
            limit: LATEST_IMAGES_PAGE,
        }),
    )
    .await?
    {
        ServerResponse::Ok(reply) => reply,
        ServerResponse::Err(failure) => return Err(failure.message),
    };
    let rows: Vec<RecordEntry> = match reply {
        ServerReply::Records(rows) => rows,
        _ => return Err("unexpected persist reply for page".into()),
    };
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
        if matches!(
            extra.get("kind").and_then(serde_json::Value::as_str),
            Some("compaction" | "notice")
        ) {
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

fn classify_avatar_url(url: String) -> Result<(Option<FieldPatch>, Option<String>), String> {
    if url.starts_with("data:") {
        return Ok((None, Some(url)));
    }
    if url.starts_with("asset:") {
        return Ok((Some(FieldPatch::Set(url)), None));
    }
    Err("avatar must be a data URL or an `asset:<path>` handle".into())
}

async fn resolve_avatar(
    agent_id: &str,
    input: &PersonaInput,
) -> Result<(Option<FieldPatch>, Option<String>), String> {
    match (given(input.avatar_asset.clone()), input.avatar) {
        (None, None) => Ok((None, None)),
        (Some(_), Some(_)) => Err("persona takes one of avatar or avatar_asset".into()),
        (Some(asset), None) => {
            let relative = asset.strip_prefix("asset:").unwrap_or("").trim();
            if relative.is_empty() {
                return Err("an avatar must be an `asset:<path>` handle".into());
            }
            Ok((Some(FieldPatch::Set(asset)), None))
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
            classify_avatar_url(url)
        }
    }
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
    let _: ExtStateResponse = call_raw(
        CORE_EXT_STATE,
        &ExtStateRequest::Set(ExtStateWrite {
            agent_id: agent_id.to_string(),
            namespace: "persona".into(),
            value_json,
        }),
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

async fn instruction(ctx: &Context) -> Result<(), String> {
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

async fn catalog(ctx: &Context) -> Result<(), String> {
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
async fn contribute(ctx: &Context, spec: ToolSpec) -> Result<(), String> {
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

async fn execute(ctx: &Context) -> Result<(), String> {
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
                let (avatar, avatar_data_url) = resolve_avatar(&agent_id, &input).await?;
                let name = given(input.name);
                let description = given(input.description).map(FieldPatch::Set);
                let has_profile_change = name.is_some()
                    || description.is_some()
                    || avatar.is_some()
                    || avatar_data_url.is_some();
                let view = if has_profile_change {
                    call_agent(&ApiRequest::Put(PutRequest {
                        id: agent_id.clone(),
                        name,
                        model: None,
                        effort: None,
                        description,
                        avatar,
                        avatar_data_url,
                        media_owner: None,
                        subagent: None,
                    }))
                    .await?
                } else {
                    call_agent(&ApiRequest::Get(GetRequest {
                        id: agent_id.clone(),
                        open: false,
                    }))
                    .await?
                };
                let persona = match given(input.text) {
                    Some(text) => Some(set_persona(&agent_id, &text).await?),
                    None => persona_of(&agent_id).await,
                };
                Ok(agent_self_from(view, persona))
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

#[derive(Debug, Deserialize)]
struct UpdateSelfBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    avatar_data_url: Option<String>,
}

async fn update_agent_self(agent_id: &str, body: UpdateSelfBody) -> Result<AgentSelf, String> {
    let name = given(body.name);
    let description = body.description.map(|raw| {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            FieldPatch::Clear
        } else {
            FieldPatch::Set(trimmed)
        }
    });
    let avatar_data_url = given(body.avatar_data_url);
    let has_profile = name.is_some() || description.is_some() || avatar_data_url.is_some();
    let view = if has_profile {
        call_agent(&ApiRequest::Put(PutRequest {
            id: agent_id.to_string(),
            name,
            model: None,
            effort: None,
            description,
            avatar: None,
            avatar_data_url,
            media_owner: None,
            subagent: None,
        }))
        .await?
    } else {
        call_agent(&ApiRequest::Get(GetRequest {
            id: agent_id.to_string(),
            open: false,
        }))
        .await?
    };
    let persona = match body.text {
        Some(text) => Some(set_persona(agent_id, &text).await?),
        None => persona_of(agent_id).await,
    };
    Ok(agent_self_from(view, persona))
}

async fn http(ctx: &Context, point_to_point: bool) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let is_get = request.method.eq_ignore_ascii_case("GET");
    let is_put = request.method.eq_ignore_ascii_case("PUT");
    let module_ok = if point_to_point {
        request.module == "ride-std-persona" || request.module == "persona"
    } else {
        request.module == "persona"
    };
    if !module_ok
        || (!is_get && !is_put)
        || !request.path.starts_with("/agents/")
        || !request.path.ends_with("/self")
    {
        if point_to_point {
            return write_json_http(
                ctx,
                404,
                &serde_json::json!({ "error": "persona route not found" }),
            );
        }
        // Not this bundle's route: let the next extension try.
        return ctx.next().await;
    }
    let id = request.path[8..request.path.len() - 5].trim_matches('/');
    let (status, answer) = if is_get {
        match agent_self(id).await {
            Ok(current) => (200, Ok(current)),
            Err(err) => (404, Err(err)),
        }
    } else {
        match serde_json::from_slice::<UpdateSelfBody>(&request.body) {
            Err(err) => (400, Err(format!("invalid persona update body: {err}"))),
            Ok(parsed) => match update_agent_self(id, parsed).await {
                Ok(updated) => (200, Ok(updated)),
                Err(err) => (400, Err(err)),
            },
        }
    };
    match answer {
        Ok(current) => write_json_http(ctx, status, &current),
        Err(err) => write_json_http(ctx, status, &serde_json::json!({ "error": err })),
    }
}

fn write_json_http<T: serde::Serialize>(
    ctx: &Context,
    status: u16,
    value: &T,
) -> Result<(), String> {
    let body = serde_json::to_vec(value).map_err(|err| err.to_string())?;
    let response = ExtHttpResponse {
        status,
        content_type: "application/json".into(),
        body,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum PersonaRpc {
    GetSelf {
        agent_id: String,
    },
    UpdateSelf {
        agent_id: String,
        #[serde(flatten)]
        body: UpdateSelfBody,
    },
}

async fn rpc(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let req: PersonaRpc = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let out = match req {
        PersonaRpc::GetSelf { agent_id } => agent_self(&agent_id)
            .await
            .and_then(|v| serde_json::to_vec(&v).map_err(|e| e.to_string())),
        PersonaRpc::UpdateSelf { agent_id, body } => update_agent_self(&agent_id, body)
            .await
            .and_then(|v| serde_json::to_vec(&v).map_err(|e| e.to_string())),
    };
    let bytes = match out {
        Ok(bytes) => bytes,
        Err(err) => {
            serde_json::to_vec(&serde_json::json!({ "error": err })).map_err(|e| e.to_string())?
        }
    };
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

    #[test]
    fn avatar_url_classification_accepts_data_and_asset_handles() {
        let (patch, data_url) =
            classify_avatar_url("data:image/png;base64,AAAA".into()).expect("data url");
        assert_eq!(patch, None);
        assert_eq!(data_url.as_deref(), Some("data:image/png;base64,AAAA"));
        let (patch, data_url) =
            classify_avatar_url("asset:avatars/x.png".into()).expect("asset handle");
        assert_eq!(patch, Some(FieldPatch::Set("asset:avatars/x.png".into())));
        assert_eq!(data_url, None);
        for bad in ["http://example.com/a.png", "avatars/x.png", "", "file:/a"] {
            assert!(classify_avatar_url(bad.into()).is_err());
        }
    }
}
