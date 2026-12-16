//! The external-sources extension: real stdio JSON-RPC supervision, moved from
//! `workspace/sources/*` and `workspace/tools/sources.rs`. Its settings live in
//! `config.extensions.sources`; its inbound messages reach agents directly over
//! `ride-std::agent::api`.

mod config;
mod supervisor;

use crate::ride::std_agent::api::{ApiReply, ApiRequest, ApiResponse, PostRequest};
use crate::ride::std_persist::types::{ServerReply, ServerRequest, ServerResponse};
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::std_workspace::ext::{
    ConfigValidateRequest, ConfigValidateResponse, InstructionResponse, InstructionSection,
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-sources/sources-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct SourcesComponent;

const SOURCES_TOOL: &str = "sources";

use crate::ride::kernel::bus::{self, CallOptions, Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

impl exports::ride::kernel::module_guest::Guest for SourcesComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        let channels = [
            "ride-std::ext::tool-catalog",
            "ride-std::ext::tool-execute",
            "ride-std::ext::config-validate",
            "ride-std::ext::config-reloaded",
            "ride-std::ext::instruction",
            "ride-std::agent::event",
            "kernel::service::changed",
        ];
        let mut subs = Vec::with_capacity(channels.len());
        for ch in channels {
            subs.push((ch, ctx.subscribe(ch.to_string()).await?));
        }
        match config::try_load().await {
            Ok(Some(sources)) => supervisor::reconcile(sources),
            Ok(None) => {}
            Err(err) => eprintln!("sources: init config load failed: {err}"),
        }
        for (ch, mut sub) in subs {
            spawn_local(async move {
                while let Some(c) = sub.next().await {
                    spawn_local(async move {
                        let res = match ch {
                            "ride-std::ext::tool-catalog" => catalog(&c).await,
                            "ride-std::ext::tool-execute" => execute(&c).await,
                            "ride-std::ext::config-validate" => validate(&c).await,
                            "ride-std::ext::config-reloaded" => {
                                reconcile_reloaded(&c.request());
                                Ok(())
                            }
                            "ride-std::ext::instruction" => instruction(&c).await,
                            "ride-std::agent::event" => {
                                supervisor::on_agent_event(&c.request()).await
                            }
                            "kernel::service::changed" => on_service_changed(&c.request()).await,
                            other => {
                                Err(format!("ride-std-ext-sources does not listen on `{other}`"))
                            }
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
        supervisor::stop_all();
        Ok(())
    }
}

export!(SourcesComponent);

async fn on_service_changed(raw: &[u8]) -> Result<(), String> {
    let Ok(payload) = serde_json::from_slice::<Value>(raw) else {
        return Ok(());
    };
    if payload.get("channel").and_then(|v| v.as_str()) == Some("ride-std::core::ext-config")
        && payload.get("status").and_then(|v| v.as_str()) == Some("ready")
        && let Ok(Some(sources)) = config::try_load().await
    {
        supervisor::reconcile(sources);
    }
    Ok(())
}

/// Post one inbound source message to an agent over `ride-std::agent::api`.
pub(crate) async fn post_to_agent(request: PostRequest) -> Result<String, String> {
    let channel = "ride-std::agent::api";
    let frame = serde_json::to_vec(&ApiRequest::Post(request)).map_err(|err| err.to_string())?;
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
    let raw_frame = ctx
        .response()
        .ok_or_else(|| format!("channel `{channel}` wrote no response"))?;
    match serde_json::from_slice::<ApiResponse>(&raw_frame).map_err(|err| err.to_string())? {
        ApiResponse::Ok(ApiReply::ItemId(id)) => Ok(id),
        ApiResponse::Ok(_) => Err(format!("unexpected reply from `{channel}`")),
        ApiResponse::Err(failure) => Err(failure.message),
    }
}

pub(crate) async fn history_last_answer(agent_id: &str) -> Option<String> {
    let channel = "ride-std::persist::server";
    let frame = serde_json::to_vec(&ServerRequest::LastAnswer(agent_id.to_string())).ok()?;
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
    .await
    .ok()?;
    let raw_frame = ctx.response()?;
    match serde_json::from_slice::<ServerResponse>(&raw_frame).ok()? {
        ServerResponse::Ok(ServerReply::Text(text)) => text,
        ServerResponse::Ok(_) | ServerResponse::Err(_) => None,
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourcesAction {
    /// Read the current sources.
    List,
    /// Add or update a source; only the fields given change.
    Set,
    /// Remove a source by name.
    Remove,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourcesInput {
    pub(crate) action: SourcesAction,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) subscribers: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) command: Option<String>,
    #[serde(default)]
    pub(crate) args: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub(crate) enabled: Option<bool>,
    #[serde(default)]
    pub(crate) tips: Option<String>,
}

const DESCRIPTION: &str = "读取、增加/修改或删除工作区的外部信息源（IM/其他来源的接入进程）。\
    `action=list` 列出当前来源（env 只给键名）；`action=set` 加或改一个来源，只有你给出的字段会变（env 按 key \
    合并，不会清掉已有的），必须最终有 `command` 和至少一个 `subscribers`；`tips` 是给 agent 的回信说明\
    （例如用哪个命令回信、注意事项），会随该来源的每条消息写进它的 info line；`action=remove` 按名字删除。\
    修改会写回 config.json 并立即 reload 生效，supervisor 会据此启动/停止对应进程。除非用户明确要接入或调整\
    信息源，否则不要改。注意：`command`/`args` 会被当成进程执行。";

fn sources_spec() -> ToolSpec {
    let schema = schemars::schema_for!(SourcesInput);
    ToolSpec {
        name: SOURCES_TOOL.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: Some(ToolDisplayMeta {
            verb: Some("sources".into()),
            style: ToolDisplayStyle::Code,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

async fn catalog(ctx: &Context) -> Result<(), String> {
    let request: ToolCatalogRequest =
        serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    if request.subagent {
        return Ok(());
    }
    let response = ToolCatalogResponse {
        specs: vec![sources_spec()],
    };
    let response_bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_response(response_bytes.as_slice());
    Ok(())
}

async fn execute(ctx: &Context) -> Result<(), String> {
    let request: ToolExecuteRequest =
        serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    if request.tool_name != SOURCES_TOOL {
        return ctx.next().await;
    }
    let (text, is_error) = match serde_json::from_str::<SourcesInput>(&request.arguments_json) {
        Err(err) => (format!("invalid sources arguments: {err}"), true),
        Ok(input) => match apply(input).await {
            Ok(text) => (text, false),
            Err(err) => (err, true),
        },
    };
    let response = ToolExecuteResponse {
        content_json: serde_json::to_string(&vec![ContentBlock::Text(text)])
            .map_err(|err| err.to_string())?,
        is_error,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_response(bytes.as_slice());
    Ok(())
}

async fn apply(input: SourcesInput) -> Result<String, String> {
    let mut sources = config::load().await?;
    match input.action {
        SourcesAction::List => {}
        SourcesAction::Remove => {
            let name = input.name.ok_or("remove needs a name")?;
            if sources.remove(&name).is_none() {
                return Err(format!("no source `{name}`"));
            }
        }
        SourcesAction::Set => {
            let name = input.name.ok_or("set needs a name")?;
            if name.trim().is_empty() {
                return Err("a source needs a name".into());
            }
            let mut source = sources.get(&name).cloned().unwrap_or(config::SourceConfig {
                enabled: true,
                subscribers: Vec::new(),
                tips: None,
                command: String::new(),
                args: Vec::new(),
                env: BTreeMap::new(),
            });
            if let Some(subscribers) = input.subscribers {
                source.subscribers = subscribers;
            }
            if let Some(command) = input.command {
                source.command = command;
            }
            if let Some(args) = input.args {
                source.args = args;
            }
            if let Some(env) = input.env {
                source.env.extend(env);
            }
            if let Some(enabled) = input.enabled {
                source.enabled = enabled;
            }
            if let Some(tips) = input.tips {
                source.tips = (!tips.trim().is_empty()).then_some(tips);
            }
            if source.command.trim().is_empty() {
                return Err(format!("source `{name}` needs a command"));
            }
            if source.subscribers.iter().all(|sub| sub.trim().is_empty()) {
                return Err(format!("source `{name}` needs at least one subscriber"));
            }
            sources.insert(name, source);
        }
    }
    if !matches!(input.action, SourcesAction::List) {
        config::save(&sources).await?;
    }
    let entries: Vec<Value> = sources
        .iter()
        .map(|(name, source)| {
            json!({
                "name": name,
                "enabled": source.enabled,
                "subscribers": source.subscribers,
                "command": source.command,
                "args": source.args,
                "env_keys": source.env.keys().collect::<Vec<_>>(),
                "tips": source.tips,
            })
        })
        .collect();
    serde_json::to_string_pretty(&json!({ "sources": entries })).map_err(|e| e.to_string())
}

fn reconcile_reloaded(frame: &[u8]) {
    let Ok(payload) = serde_json::from_slice::<ConfigValidateRequest>(frame) else {
        return;
    };
    let extensions: BTreeMap<String, Value> =
        serde_json::from_str(&payload.extensions_json).unwrap_or_default();
    let sources: BTreeMap<String, config::SourceConfig> = extensions
        .get(config::NAMESPACE)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    supervisor::reconcile(sources);
}

async fn validate(ctx: &Context) -> Result<(), String> {
    let request: ConfigValidateRequest =
        serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    let mut issues = Vec::new();
    let extensions: BTreeMap<String, Value> =
        serde_json::from_str(&request.extensions_json).unwrap_or_default();
    if let Some(sources) = extensions.get("sources").and_then(|v| v.as_object()) {
        for (name, value) in sources {
            if value
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .is_empty()
            {
                issues.push(format!("source `{name}` needs a command"));
            }
            if !value
                .get("subscribers")
                .and_then(|v| v.as_array())
                .is_some_and(|list| !list.is_empty())
            {
                issues.push(format!("source `{name}` needs at least one subscriber"));
            }
        }
    }
    if !issues.is_empty() {
        let response_bytes = serde_json::to_vec(&ConfigValidateResponse { issues })
            .map_err(|err| err.to_string())?;
        ctx.set_response(response_bytes.as_slice());
    }
    Ok(())
}

async fn instruction(ctx: &Context) -> Result<(), String> {
    let response = InstructionResponse {
        sections: vec![InstructionSection {
            id: "sources".into(),
            priority: 70,
            content: "外部消息来源由 `sources` 配置；来自来源的消息会带有 `source` 元数据。".into(),
        }],
    };
    let response_bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_response(response_bytes.as_slice());
    Ok(())
}
