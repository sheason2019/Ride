//! Point-to-point `kernel::ext_http` and `kernel::module_rpc` handlers for
//! `ride-std-workspace`, exposing config, provider/model metadata, and models
//! without going through legacy `ride-std`-specific host commands.

use crate::config::{ModelEntry, RideConfig, RideConfigPatch};
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::{ExtHttpRequest, ExtHttpResponse};
use crate::server::{apply_config, workspace};
use serde::Deserialize;
use serde_json::{Value, json};

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const API_TYPES: [&str; 3] = [
    "openai_chat_complete",
    "openai_responses",
    "anthropic_messages",
];
const DEFAULT_API_TYPE: &str = "openai_chat_complete";

fn meta_json() -> Value {
    json!({
        "efforts": EFFORTS,
        "api_types": API_TYPES,
        "default_api_type": DEFAULT_API_TYPE,
    })
}

fn models_summary(models: &[ModelEntry]) -> String {
    if models.is_empty() {
        return "0 models".to_string();
    }
    let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
    format!("{} models ({})", models.len(), names.join(", "))
}

fn write_http_json(ctx: &Context, status: u16, value: Value) -> Result<(), String> {
    let body = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    let reply = ExtHttpResponse {
        status,
        content_type: "application/json".into(),
        body,
    };
    let bytes = serde_json::to_vec(&reply).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn apply_http_config(cfg: RideConfig) -> (u16, Value) {
    match workspace() {
        Ok(ws) => match apply_config(&ws, cfg).await {
            Ok(models) => (200, json!({ "models": models })),
            Err(err) => (err.status.unwrap_or(400), json!({ "error": err.message })),
        },
        Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
    }
}

pub(crate) async fn handle_ext_http(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let req: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let method = req.method.to_ascii_uppercase();
    let (status, payload) = match (method.as_str(), req.path.as_str()) {
        ("GET", "/meta") => (200, meta_json()),
        ("GET", "/models") => match workspace() {
            Ok(ws) => (200, json!(ModelEntry::list(&ws.config()))),
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("GET", "/config") => match workspace() {
            Ok(ws) => (200, json!(*ws.config())),
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("PUT", "/config") => match serde_json::from_slice::<RideConfig>(&req.body) {
            Err(err) => (400, json!({ "error": format!("invalid config: {err}") })),
            Ok(cfg) => apply_http_config(cfg).await,
        },
        ("PATCH", "/config") => match serde_json::from_slice::<RideConfigPatch>(&req.body) {
            Err(err) => (
                400,
                json!({ "error": format!("invalid config patch: {err}") }),
            ),
            Ok(patch) => match workspace() {
                Ok(ws) => {
                    let mut cfg = (*ws.config()).clone();
                    patch.apply(&mut cfg);
                    apply_http_config(cfg).await
                }
                Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
            },
        },
        ("POST", "/config/reload") => match workspace() {
            Ok(ws) => match crate::config::load_config() {
                Ok(cfg) => match ws.reload(cfg).await {
                    Ok(()) => {
                        let models = ModelEntry::list(&ws.config());
                        let summary = models_summary(&models);
                        (200, json!({ "summary": summary, "models": models }))
                    }
                    Err(err) => (500, json!({ "error": err.to_string() })),
                },
                Err(err) => (400, json!({ "error": err })),
            },
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("POST", "/config/issues") => match serde_json::from_slice::<RideConfig>(&req.body) {
            Err(err) => (400, json!({ "error": format!("invalid config: {err}") })),
            Ok(cfg) => {
                let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
                (200, json!({ "issues": issues }))
            }
        },
        ("GET", "/config/export") => match workspace() {
            Ok(ws) => match serde_json::to_string_pretty(&*ws.config()) {
                Ok(raw) => (200, json!({ "raw": raw })),
                Err(err) => (500, json!({ "error": err.to_string() })),
            },
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("POST", "/config/import") => {
            #[derive(Deserialize)]
            struct ImportBody {
                raw: String,
            }
            match serde_json::from_slice::<ImportBody>(&req.body) {
                Err(err) => (
                    400,
                    json!({ "error": format!("invalid import body: {err}") }),
                ),
                Ok(body) => match serde_json::from_str::<RideConfig>(&body.raw) {
                    Err(err) => (
                        400,
                        json!({ "error": format!("invalid config json: {err}") }),
                    ),
                    Ok(cfg) => apply_http_config(cfg).await,
                },
            }
        }
        _ => (404, json!({ "error": "workspace route not found" })),
    };
    write_http_json(ctx, status, payload)
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WorkspaceRpc {
    Meta,
    Models,
    GetConfig,
    PutConfig { config: Value },
    PatchConfig { patch: Value },
    ReloadConfig,
    ConfigIssues { raw: String },
    ExportSettings,
    ImportSettings { raw: String },
}

pub(crate) async fn handle_module_rpc(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let req: WorkspaceRpc = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let result: Result<Value, String> = match req {
        WorkspaceRpc::Meta => Ok(meta_json()),
        WorkspaceRpc::Models => workspace()
            .map(|ws| json!(ModelEntry::list(&ws.config())))
            .map_err(|e| e.message),
        WorkspaceRpc::GetConfig => workspace()
            .map(|ws| json!(*ws.config()))
            .map_err(|e| e.message),
        WorkspaceRpc::PutConfig { config } => {
            let cfg: RideConfig = serde_json::from_value(config).map_err(|e| e.to_string())?;
            let ws = workspace().map_err(|e| e.message)?;
            let models = apply_config(&ws, cfg).await.map_err(|e| e.message)?;
            Ok(json!({ "models": models }))
        }
        WorkspaceRpc::PatchConfig { patch } => {
            let patch: RideConfigPatch =
                serde_json::from_value(patch).map_err(|e| e.to_string())?;
            let ws = workspace().map_err(|e| e.message)?;
            let mut cfg = (*ws.config()).clone();
            patch.apply(&mut cfg);
            let models = apply_config(&ws, cfg).await.map_err(|e| e.message)?;
            Ok(json!({ "models": models }))
        }
        WorkspaceRpc::ReloadConfig => {
            let ws = workspace().map_err(|e| e.message)?;
            let cfg = crate::config::load_config()?;
            ws.reload(cfg).await.map_err(|e| e.to_string())?;
            let models = ModelEntry::list(&ws.config());
            let summary = models_summary(&models);
            Ok(json!({ "summary": summary, "models": models }))
        }
        WorkspaceRpc::ConfigIssues { raw } => {
            let cfg: RideConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
            Ok(json!({ "issues": issues }))
        }
        WorkspaceRpc::ExportSettings => {
            let ws = workspace().map_err(|e| e.message)?;
            let raw = serde_json::to_string_pretty(&*ws.config()).map_err(|e| e.to_string())?;
            Ok(json!({ "raw": raw }))
        }
        WorkspaceRpc::ImportSettings { raw } => {
            let cfg: RideConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let ws = workspace().map_err(|e| e.message)?;
            let models = apply_config(&ws, cfg).await.map_err(|e| e.message)?;
            Ok(json!({ "models": models }))
        }
    };
    let value = match result {
        Ok(val) => val,
        Err(err) => return Err(err),
    };
    let bytes = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}
