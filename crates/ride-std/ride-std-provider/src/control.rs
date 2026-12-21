//! Provider control plane: shared `config.json["providers"]` state,
//! `#reload` / `#catalog` / `#rpc` handlers, and `#models/live` broadcast.

use crate::config::{
    ProvidersConfig, ProvidersConfigPatch, load_config, reload_shared_config, save_config,
};
use crate::ride::kernel::bus::{
    self, CongestionControl, Delivery, Priority, PublishOptions, PublishTarget,
};
use crate::ride::std_provider::provider::{CatalogResponse, PublicModel};
use crate::ride::std_provider::types::{Effort, ModelConfig, ProviderConfig};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock, RwLock};

pub(crate) const MODELS_LIVE_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#models/live";
pub(crate) const RELOAD_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#reload";
pub(crate) const RPC_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#rpc";
pub(crate) const CATALOG_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#catalog";
pub(crate) const CONFIG_CHANGED_CHANNEL: &str = "host/kernel#config/changed";

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const API_TYPES: [&str; 3] = [
    "openai_chat_complete",
    "openai_responses",
    "anthropic_messages",
];
const DEFAULT_API_TYPE: &str = "openai_chat_complete";

pub(crate) struct ProviderState {
    config: RwLock<Arc<ProvidersConfig>>,
}

impl ProviderState {
    fn open(config: ProvidersConfig) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
        })
    }

    pub(crate) fn config(&self) -> Arc<ProvidersConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }

    pub(crate) async fn publish_catalog(&self) {
        let catalog = self.config().to_catalog();
        if let Ok(bytes) = serde_json::to_vec(&catalog) {
            let _ = bus::publish(
                MODELS_LIVE_CHANNEL.to_string(),
                bytes,
                PublishOptions {
                    target: PublishTarget::Broadcast,
                    ordering_key: None,
                    congestion: CongestionControl::Block,
                    priority: Priority::InteractiveHigh,
                    express: false,
                },
            )
            .await;
        }
    }

    async fn reload(&self, config: ProvidersConfig) {
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
        self.publish_catalog().await;
    }
}

static STATE: LazyLock<RwLock<Option<Arc<ProviderState>>>> = LazyLock::new(|| RwLock::new(None));

fn state() -> Result<Arc<ProviderState>, String> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| "provider state not initialized".to_string())
}

pub(crate) async fn open_provider() -> Result<(), String> {
    let config = load_config().await?;
    let held = ProviderState::open(config);
    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(held);
    Ok(())
}

pub(crate) fn retire() {
    let _ = STATE.write().unwrap_or_else(|e| e.into_inner()).take();
}

pub(crate) async fn handle_config_changed(payload: &[u8]) -> Result<(), String> {
    #[derive(Deserialize)]
    struct ChangedEvent {
        #[serde(default)]
        sections: Vec<String>,
    }
    let event: ChangedEvent = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(_) => return Ok(()),
    };
    if !event.sections.iter().any(|s| s == "providers") {
        return Ok(());
    }
    let ps = state()?;
    let cfg = load_config().await?;
    if cfg != *ps.config() {
        ps.reload(cfg).await;
    }
    Ok(())
}

pub(crate) fn resolve_stream_model(
    name: &str,
    effort: Option<Effort>,
) -> Result<(ProviderConfig, ModelConfig), String> {
    let cfg = state()?.config();
    let resolved = cfg.resolve_model(name)?;
    let model = resolved.model_config(effort);
    Ok((resolved.endpoint, model))
}

pub(crate) async fn apply_config(
    ps: &ProviderState,
    config: ProvidersConfig,
) -> Result<Vec<PublicModel>, String> {
    if let Some(issue) = config.issues().first() {
        return Err(issue.message());
    }
    save_config(&config).await?;
    ps.reload(config).await;
    Ok(ps.config().to_catalog().models)
}

pub(crate) async fn publish_models_changed() {
    if let Ok(ps) = state() {
        ps.publish_catalog().await;
    }
}

pub(crate) async fn handle_reload() -> Result<Vec<u8>, String> {
    let ps = state()?;
    let cfg = reload_shared_config().await?;
    ps.reload(cfg).await;
    let catalog: CatalogResponse = ps.config().to_catalog();
    serde_json::to_vec(&catalog).map_err(|err| err.to_string())
}

pub(crate) fn handle_catalog() -> Result<Vec<u8>, String> {
    let cfg = state()?.config();
    let catalog: CatalogResponse = cfg.to_catalog();
    serde_json::to_vec(&catalog).map_err(|err| err.to_string())
}

fn meta_json() -> Value {
    json!({
        "efforts": EFFORTS,
        "api_types": API_TYPES,
        "default_api_type": DEFAULT_API_TYPE,
    })
}

fn models_summary(models: &[PublicModel]) -> String {
    if models.is_empty() {
        return "0 models".to_string();
    }
    let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
    format!("{} models ({})", models.len(), names.join(", "))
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
    ConfigIssues { config: Value },
}

pub(crate) async fn handle_module_rpc(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ProviderModuleRpc =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let value: Value = match req {
        ProviderModuleRpc::Meta => meta_json(),
        ProviderModuleRpc::Models => json!(state()?.config().to_catalog().models),
        ProviderModuleRpc::GetConfig => json!(*state()?.config()),
        ProviderModuleRpc::PutConfig { config } => {
            let cfg: ProvidersConfig = serde_json::from_value(config).map_err(|e| e.to_string())?;
            let ps = state()?;
            let models = apply_config(&ps, cfg).await?;
            json!({ "models": models })
        }
        ProviderModuleRpc::PatchConfig { patch } => {
            let patch: ProvidersConfigPatch =
                serde_json::from_value(patch).map_err(|e| e.to_string())?;
            let ps = state()?;
            let mut cfg = (*ps.config()).clone();
            patch.apply(&mut cfg);
            let models = apply_config(&ps, cfg).await?;
            json!({ "models": models })
        }
        ProviderModuleRpc::ReloadConfig => {
            let ps = state()?;
            let cfg = reload_shared_config().await?;
            ps.reload(cfg).await;
            let models = ps.config().to_catalog().models;
            let summary = models_summary(&models);
            json!({ "summary": summary, "models": models })
        }
        ProviderModuleRpc::ConfigIssues { config } => {
            let cfg: ProvidersConfig = serde_json::from_value(config).map_err(|e| e.to_string())?;
            let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
            json!({ "issues": issues })
        }
    };
    serde_json::to_vec(&value).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_module_rpc_wire_shapes_parse() {
        let meta: ProviderModuleRpc = serde_json::from_value(json!({ "op": "meta" })).unwrap();
        assert!(matches!(meta, ProviderModuleRpc::Meta));
        let get: ProviderModuleRpc = serde_json::from_value(json!({ "op": "get_config" })).unwrap();
        assert!(matches!(get, ProviderModuleRpc::GetConfig));
        let put: ProviderModuleRpc =
            serde_json::from_value(json!({ "op": "put_config", "config": { "providers": {} } }))
                .unwrap();
        assert!(matches!(put, ProviderModuleRpc::PutConfig { .. }));
        let issues: ProviderModuleRpc =
            serde_json::from_value(json!({ "op": "config_issues", "config": { "providers": {} } }))
                .unwrap();
        assert!(matches!(issues, ProviderModuleRpc::ConfigIssues { .. }));
        let reload: ProviderModuleRpc =
            serde_json::from_value(json!({ "op": "reload_config" })).unwrap();
        assert!(matches!(reload, ProviderModuleRpc::ReloadConfig));
    }
}
