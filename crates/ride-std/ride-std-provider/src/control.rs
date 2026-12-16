//! Provider control plane: `/bundle/providers.json` state, `models` live
//! stream, `rpc`, `kernel::ext_http` / `kernel::module_rpc`, and
//! `ride-std::provider::catalog` / `models-changed`.

use crate::config::{ModelEntry, ProvidersConfig, ProvidersConfigPatch, load_config, save_config};
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_provider::provider::CatalogResponse;
use crate::ride::std_provider::rpc::{RpcOp, RpcOutcome, RpcReply, RpcRequest, RpcResponse};
use crate::ride::std_provider::types::{
    Effort, ExtHttpRequest, ExtHttpResponse, Failure, ModelConfig, ProviderConfig,
};
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::broadcast;
use wit_bindgen::rt::async_support::spawn_local;

pub(crate) const MODELS_STREAM: &str = "ghcr.io/sheason2019/ride-api/provider#models";
pub(crate) const RPC_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#rpc";
pub(crate) const EXT_HTTP_CHANNEL: &str = "host/kernel#ext/http";
pub(crate) const MODULE_RPC_CHANNEL: &str = "host/kernel#module/rpc";
pub(crate) const CATALOG_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#catalog";
const MODELS_CHANGED_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#models-changed";

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const API_TYPES: [&str; 3] = [
    "openai_chat_complete",
    "openai_responses",
    "anthropic_messages",
];
const DEFAULT_API_TYPE: &str = "openai_chat_complete";

pub(crate) struct ProviderState {
    config: RwLock<Arc<ProvidersConfig>>,
    reloads: broadcast::Sender<()>,
}

impl ProviderState {
    fn open(config: ProvidersConfig) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
            reloads: broadcast::channel(1).0,
        })
    }

    pub(crate) fn config(&self) -> Arc<ProvidersConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }

    pub(crate) async fn publish_catalog(&self) {
        let catalog = self.config().to_catalog();
        if let Ok(bytes) = serde_json::to_vec(&catalog) {
            let _ = crate::network::publish(MODELS_CHANGED_CHANNEL, bytes).await;
        }
    }

    async fn reload(&self, config: ProvidersConfig) {
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
        let _ = self.reloads.send(());
        self.publish_catalog().await;
    }
}

static STATE: LazyLock<RwLock<Option<Arc<ProviderState>>>> = LazyLock::new(|| RwLock::new(None));

fn state() -> Result<Arc<ProviderState>, Failure> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| failure_with_status("unavailable", "provider state not initialized", 503))
}

pub(crate) fn open_provider() -> Result<(), String> {
    let config = load_config()?;
    let held = ProviderState::open(config);
    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(held);
    Ok(())
}

pub(crate) fn resolve_stream_model(
    name: &str,
    effort: Option<Effort>,
) -> Result<(ProviderConfig, ModelConfig), String> {
    let cfg = state().map_err(|f| f.message)?.config();
    let resolved = cfg.resolve_model(name)?;
    let model = resolved.model_config(effort);
    Ok((resolved.endpoint, model))
}

pub(crate) async fn apply_config(
    ps: &ProviderState,
    config: ProvidersConfig,
) -> Result<Vec<ModelEntry>, Failure> {
    if let Some(issue) = config.issues().first() {
        return Err(invalid_request(issue.message()));
    }
    save_config(&config).map_err(invalid_request)?;
    ps.reload(config).await;
    Ok(ModelEntry::list(&ps.config()))
}

pub(crate) async fn publish_models_changed() {
    if let Ok(ps) = state() {
        ps.publish_catalog().await;
    }
}

pub(crate) fn handle_catalog() -> Result<Vec<u8>, String> {
    let cfg = state().map_err(|f| f.message)?.config();
    let catalog: CatalogResponse = cfg.to_catalog();
    serde_json::to_vec(&catalog).map_err(|err| err.to_string())
}

pub(crate) async fn handle_rpc(peer: String, text: String) {
    let Ok(request) = serde_json::from_str::<RpcRequest>(&text) else {
        return;
    };
    let outcome = match dispatch_op(request.op).await {
        Ok(reply) => RpcOutcome::Ok(reply),
        Err(err) => RpcOutcome::Err(err),
    };
    let frame = RpcResponse {
        id: request.id,
        outcome,
    };
    if let Ok(encoded) = serde_json::to_string(&frame) {
        crate::network::emit(RPC_CHANNEL, Some(&peer), encoded).await;
    }
}

async fn dispatch_op(op: RpcOp) -> Result<RpcReply, Failure> {
    let ps = state()?;
    match op {
        RpcOp::GetConfig => Ok(RpcReply::Json(to_json(&(*ps.config()))?)),
        RpcOp::PutConfig(json) => {
            let cfg = serde_json::from_str::<ProvidersConfig>(&json).map_err(bad_body)?;
            let models = apply_config(&ps, cfg).await?;
            Ok(RpcReply::Json(to_json(&models)?))
        }
        RpcOp::PatchConfig(json) => {
            let patch = serde_json::from_str::<ProvidersConfigPatch>(&json).map_err(bad_body)?;
            let mut cfg = (*ps.config()).clone();
            patch.apply(&mut cfg);
            let models = apply_config(&ps, cfg).await?;
            Ok(RpcReply::Json(to_json(&models)?))
        }
        RpcOp::ReloadConfig => {
            let cfg = load_config().map_err(invalid_request)?;
            ps.reload(cfg).await;
            Ok(RpcReply::Json(to_json(&ModelEntry::list(&ps.config()))?))
        }
    }
}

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

async fn apply_http_config(cfg: ProvidersConfig) -> (u16, Value) {
    match state() {
        Ok(ps) => match apply_config(&ps, cfg).await {
            Ok(models) => (200, json!({ "models": models })),
            Err(err) => (err.status.unwrap_or(400), json!({ "error": err.message })),
        },
        Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
    }
}

pub(crate) async fn handle_ext_http(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ExtHttpRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let method = req.method.to_ascii_uppercase();
    let (status, payload) = match (method.as_str(), req.path.as_str()) {
        ("GET", "/meta") => (200, meta_json()),
        ("GET", "/models") => match state() {
            Ok(ps) => (200, json!(ModelEntry::list(&ps.config()))),
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("GET", "/config") => match state() {
            Ok(ps) => (200, json!(*ps.config())),
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("PUT", "/config") => match serde_json::from_slice::<ProvidersConfig>(&req.body) {
            Err(err) => (400, json!({ "error": format!("invalid config: {err}") })),
            Ok(cfg) => apply_http_config(cfg).await,
        },
        ("PATCH", "/config") => match serde_json::from_slice::<ProvidersConfigPatch>(&req.body) {
            Err(err) => (
                400,
                json!({ "error": format!("invalid config patch: {err}") }),
            ),
            Ok(patch) => match state() {
                Ok(ps) => {
                    let mut cfg = (*ps.config()).clone();
                    patch.apply(&mut cfg);
                    apply_http_config(cfg).await
                }
                Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
            },
        },
        ("POST", "/config/reload") => match state() {
            Ok(ps) => match load_config() {
                Ok(cfg) => {
                    ps.reload(cfg).await;
                    let models = ModelEntry::list(&ps.config());
                    let summary = models_summary(&models);
                    (200, json!({ "summary": summary, "models": models }))
                }
                Err(err) => (400, json!({ "error": err })),
            },
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("POST", "/config/issues") => match serde_json::from_slice::<ProvidersConfig>(&req.body) {
            Err(err) => (400, json!({ "error": format!("invalid config: {err}") })),
            Ok(cfg) => {
                let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
                (200, json!({ "issues": issues }))
            }
        },
        ("GET", "/config/export") => match state() {
            Ok(ps) => match serde_json::to_string_pretty(&*ps.config()) {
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
                Ok(body) => match serde_json::from_str::<ProvidersConfig>(&body.raw) {
                    Err(err) => (
                        400,
                        json!({ "error": format!("invalid config json: {err}") }),
                    ),
                    Ok(cfg) => apply_http_config(cfg).await,
                },
            }
        }
        _ => (404, json!({ "error": "provider route not found" })),
    };
    let body = serde_json::to_vec(&payload).map_err(|err| err.to_string())?;
    let reply = ExtHttpResponse {
        status,
        content_type: "application/json".into(),
        body,
    };
    serde_json::to_vec(&reply).map_err(|err| err.to_string())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ProviderModuleRpc {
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

pub(crate) async fn handle_module_rpc(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ProviderModuleRpc =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let value: Value = match req {
        ProviderModuleRpc::Meta => meta_json(),
        ProviderModuleRpc::Models => {
            let ps = state().map_err(|e| e.message)?;
            json!(ModelEntry::list(&ps.config()))
        }
        ProviderModuleRpc::GetConfig => {
            let ps = state().map_err(|e| e.message)?;
            json!(*ps.config())
        }
        ProviderModuleRpc::PutConfig { config } => {
            let cfg: ProvidersConfig = serde_json::from_value(config).map_err(|e| e.to_string())?;
            let ps = state().map_err(|e| e.message)?;
            let models = apply_config(&ps, cfg).await.map_err(|e| e.message)?;
            json!({ "models": models })
        }
        ProviderModuleRpc::PatchConfig { patch } => {
            let patch: ProvidersConfigPatch =
                serde_json::from_value(patch).map_err(|e| e.to_string())?;
            let ps = state().map_err(|e| e.message)?;
            let mut cfg = (*ps.config()).clone();
            patch.apply(&mut cfg);
            let models = apply_config(&ps, cfg).await.map_err(|e| e.message)?;
            json!({ "models": models })
        }
        ProviderModuleRpc::ReloadConfig => {
            let ps = state().map_err(|e| e.message)?;
            let cfg = load_config()?;
            ps.reload(cfg).await;
            let models = ModelEntry::list(&ps.config());
            let summary = models_summary(&models);
            json!({ "summary": summary, "models": models })
        }
        ProviderModuleRpc::ConfigIssues { raw } => {
            let cfg: ProvidersConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
            json!({ "issues": issues })
        }
        ProviderModuleRpc::ExportSettings => {
            let ps = state().map_err(|e| e.message)?;
            let raw = serde_json::to_string_pretty(&*ps.config()).map_err(|e| e.to_string())?;
            json!({ "raw": raw })
        }
        ProviderModuleRpc::ImportSettings { raw } => {
            let cfg: ProvidersConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let ps = state().map_err(|e| e.message)?;
            let models = apply_config(&ps, cfg).await.map_err(|e| e.message)?;
            json!({ "models": models })
        }
    };
    serde_json::to_vec(&value).map_err(|err| err.to_string())
}

type StreamKey = (String, String);

static STREAMS: LazyLock<RwLock<HashMap<StreamKey, Arc<PeerStream>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

struct PeerStream {
    key: StreamKey,
    abort: futures::future::AbortHandle,
}

impl PeerStream {
    fn replace(
        channel: &str,
        peer: String,
    ) -> (Arc<PeerStream>, futures::future::AbortRegistration) {
        let key = (channel.to_string(), peer);
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = streams.remove(&key) {
            old.abort.abort();
        }
        let (abort, registration) = futures::future::AbortHandle::new_pair();
        let held = Arc::new(PeerStream {
            key: key.clone(),
            abort,
        });
        streams.insert(key, held.clone());
        (held, registration)
    }

    fn open(channel: &str, peer: String) {
        let (held, registration) = Self::replace(channel, peer);
        drop(spawn_local(async move {
            let _ = futures::future::Abortable::new(held.serve(), registration).await;
        }));
    }

    async fn serve(self: Arc<Self>) {
        let (channel, peer) = &self.key;
        let ps = match state() {
            Ok(ps) => ps,
            Err(_) => {
                self.retire_self();
                return;
            }
        };
        if channel != MODELS_STREAM {
            if let Ok(text) = error_frame(failure_with_status("not_found", "not found", 404)) {
                crate::network::emit(channel, Some(peer), text).await;
            }
            self.retire_self();
            return;
        }
        let mut frames = ws_models(ps);
        while let Some(text) = frames.next().await {
            if !crate::network::emit(channel, Some(peer), text).await {
                break;
            }
        }
        self.retire_self();
    }

    fn retire_self(&self) {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if streams
            .get(&self.key)
            .is_some_and(|held| std::ptr::eq(Arc::as_ptr(held), self))
        {
            streams.remove(&self.key);
        }
    }
}

pub(crate) async fn handle_link_event(channel: &str, peer: &str, text: String) {
    if channel == crate::network::LINK_ERROR {
        eprintln!("warning: link {peer} refused a write: {text}");
        return;
    }
    if channel == crate::network::LINK_GONE {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<StreamKey> = streams.keys().filter(|k| k.1 == peer).cloned().collect();
        let taken: Vec<Arc<PeerStream>> = keys
            .into_iter()
            .filter_map(|k| streams.remove(&k))
            .collect();
        drop(streams);
        for old in taken {
            old.abort.abort();
        }
    }
}

pub(crate) fn open_models_stream(peer: String) {
    PeerStream::open(MODELS_STREAM, peer);
}

pub(crate) async fn retire() {
    let state_slot = STATE.write().unwrap_or_else(|e| e.into_inner()).take();
    let held: Vec<Arc<PeerStream>> = STREAMS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, s)| s)
        .collect();
    for stream in held {
        stream.abort.abort();
        let (channel, peer) = &stream.key;
        if let Ok(text) = error_frame(failure_with_status(
            "stream_gone",
            "the daemon module was replaced; subscribe again",
            503,
        )) {
            crate::network::emit(channel, Some(peer), text).await;
        }
    }
    drop(state_slot);
}

fn ws_models(ps: Arc<ProviderState>) -> BoxStream<'static, String> {
    let reloads = heard(ps.reloads.subscribe());
    futures::stream::once(async {})
        .chain(reloads)
        .map(move |()| ModelEntry::list(&ps.config()))
        .filter_map(|item| async move { serde_json::to_string(&item).ok() })
        .boxed()
}

fn heard<T: Clone + Send + 'static>(
    mut receiver: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    async_stream::stream! {
        loop {
            match receiver.recv().await {
                Ok(item) => yield item,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}

fn error_frame(failure: Failure) -> Result<String, serde_json::Error> {
    serde_json::to_string(&json!({
        "type": "error",
        "failure": failure,
    }))
}

fn to_json<T: Serialize>(value: &T) -> Result<String, Failure> {
    serde_json::to_string(value)
        .map_err(|err| failure_with_status("internal", err.to_string(), 500))
}

fn invalid_request(message: impl Into<String>) -> Failure {
    failure_with_status("invalid_request", message, 400)
}

fn bad_body(err: impl std::fmt::Display) -> Failure {
    failure_with_status("bad_body", format!("bad body: {err}"), 400)
}

fn failure_with_status(
    code: impl Into<String>,
    message: impl Into<String>,
    status: u16,
) -> Failure {
    Failure {
        code: code.into(),
        message: message.into(),
        status: Some(status),
        detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_rpc_wire_shape_matches_cli_client() {
        let raw = r#"{"id":"req-1","op":"ReloadConfig"}"#;
        let req: RpcRequest = serde_json::from_str(raw).expect("reload op parses");
        assert!(matches!(req.op, RpcOp::ReloadConfig));
        let resp = RpcResponse {
            id: req.id,
            outcome: RpcOutcome::Ok(RpcReply::Json("[]".into())),
        };
        let encoded = serde_json::to_value(&resp).expect("response encodes");
        assert_eq!(encoded["id"], "req-1");
        assert_eq!(encoded["outcome"]["Ok"]["Json"], "[]");
    }
}
