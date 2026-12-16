//! The external-sources extension: real stdio JSON-RPC supervision and
//! `/bundle/sources.json` ownership. Its inbound messages reach agents directly
//! over `ride-std::agent::api`.

mod config;
mod supervisor;

use crate::ride::std_agent::api::{ApiReply, ApiRequest, ApiResponse, PostRequest};
use crate::ride::std_agent::ext::{
    InstructionResponse, InstructionSection, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};
use crate::ride::std_provider::types::{
    ContentBlock, ExtHttpRequest, ExtHttpResponse, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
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
const AGENT_API: &str = "ghcr.io/sheason2019/ride-api/agent#api";

use crate::ride::kernel::bus::{self, CallOptions, Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

impl exports::ride::kernel::module_guest::Guest for SourcesComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        let channels = [
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog",
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self",
            "ghcr.io/sheason2019/ride-api/agent#ext/instruction",
            "ghcr.io/sheason2019/ride-api/agent#event",
            "host/kernel#ext/http",
        ];
        let mut subs = Vec::with_capacity(channels.len());
        for ch in channels {
            subs.push((ch, ctx.subscribe(ch.to_string()).await?));
        }
        match config::load() {
            Ok(sources) => supervisor::reconcile(sources),
            Err(err) => eprintln!("sources: init config load failed: {err}"),
        }
        for (ch, mut sub) in subs {
            spawn_local(async move {
                while let Some(c) = sub.next().await {
                    spawn_local(async move {
                        let res = match ch {
                            "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog" => {
                                catalog(&c).await
                            }
                            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute" => {
                                execute(&c).await
                            }
                            "ghcr.io/sheason2019/ride-api/agent#ext/instruction" => {
                                instruction(&c).await
                            }
                            "ghcr.io/sheason2019/ride-api/agent#event" => {
                                supervisor::on_agent_event(&c.request()).await
                            }
                            "host/kernel#ext/http" => http(&c),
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

/// Post one inbound source message to an agent over `ghcr.io/sheason2019/ride-api/agent#api`.
pub(crate) async fn post_to_agent(request: PostRequest) -> Result<String, String> {
    let channel = AGENT_API;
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
    let channel = AGENT_API;
    let frame = serde_json::to_vec(&ApiRequest::LastAnswer(agent_id.to_string())).ok()?;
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
    match serde_json::from_slice::<ApiResponse>(&raw_frame).ok()? {
        ApiResponse::Ok(ApiReply::Text(text)) => text,
        ApiResponse::Ok(_) | ApiResponse::Err(_) => None,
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
    修改会写回 sources.json 并立即生效，supervisor 会据此启动/停止对应进程。除非用户明确要接入或调整\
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
        return Err(format!("unknown sources tool: {}", request.tool_name));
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
    let mut sources = config::load()?;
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
        config::save(&sources)?;
        supervisor::reconcile(sources.clone());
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
    ctx.set_response(bytes.as_slice());
    Ok(())
}

fn http(ctx: &Context) -> Result<(), String> {
    let request: ExtHttpRequest =
        serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    let path = request.path.trim_end_matches('/');
    let valid_path = path.is_empty() || path == "/config" || path == "/sources";
    if !valid_path {
        return write_json_http(ctx, 404, &json!({ "error": "sources route not found" }));
    }
    if request.method.eq_ignore_ascii_case("GET") {
        return match config::load() {
            Ok(sources) => write_json_http(ctx, 200, &json!({ "sources": sources })),
            Err(err) => write_json_http(ctx, 500, &json!({ "error": err })),
        };
    }
    if request.method.eq_ignore_ascii_case("PUT") {
        let parsed: BTreeMap<String, config::SourceConfig> =
            match serde_json::from_slice(&request.body) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return write_json_http(
                        ctx,
                        400,
                        &json!({ "error": format!("invalid sources JSON: {err}") }),
                    );
                }
            };
        if let Err(err) = config::save(&parsed) {
            return write_json_http(ctx, 400, &json!({ "error": err }));
        }
        supervisor::reconcile(parsed.clone());
        return write_json_http(ctx, 200, &json!({ "sources": parsed }));
    }
    write_json_http(ctx, 405, &json!({ "error": "method not allowed" }))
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
