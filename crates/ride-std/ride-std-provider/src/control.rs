//! Provider control plane: shared `config.json["providers"]` state,
//! `#reload` / `#catalog` / `#providers` handlers, and `#models/live` broadcast.

use crate::config::{ProvidersConfig, load_config, reload_shared_config, save_config};
use crate::ride::kernel::bus::{
    self, CongestionControl, Delivery, Priority, PublishOptions, PublishTarget,
};
use crate::ride::std_provider::provider::{
    CatalogResponse, ProvidersApplyResponse, ProvidersRequest, PublicModel,
};
use crate::ride::std_provider::types::{Effort, ModelConfig, ProviderConfig};
use serde::Deserialize;
use std::sync::{Arc, LazyLock, RwLock};

pub(crate) const MODELS_LIVE_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-provider#models/live";
pub(crate) const RELOAD_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-provider#reload";
pub(crate) const CATALOG_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-provider#catalog";
pub(crate) const PROVIDERS_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-provider#providers";
pub(crate) const CONFIG_CHANGED_CHANNEL: &str = "host/kernel#config/changed";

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
                    trace_id: None,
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

pub(crate) fn current_config() -> Result<Arc<ProvidersConfig>, String> {
    Ok(state()?.config())
}

pub(crate) async fn reload_config(config: ProvidersConfig) -> Result<Vec<PublicModel>, String> {
    let ps = state()?;
    ps.reload(config).await;
    Ok(ps.config().to_catalog().models)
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

fn is_trusted_config_caller(caller: &str) -> bool {
    caller == "ghcr.io/sheason2019/ride-std-chat" || caller.starts_with("host/")
}

pub(crate) async fn handle_providers(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ProvidersRequest = serde_json::from_slice(&d.payload())
        .map_err(|err| format!("invalid providers request: {err}"))?;
    match req {
        ProvidersRequest::Get => {
            let cfg = current_config()?;
            let resp = cfg.to_providers();
            serde_json::to_vec(&resp).map_err(|err| err.to_string())
        }
        ProvidersRequest::Validate(inputs) => {
            let existing = current_config()?;
            let providers = existing.to_providers().providers;
            let resp = match existing.apply_providers(inputs) {
                Ok(_) => ProvidersApplyResponse {
                    ok: true,
                    issues: Vec::new(),
                    providers,
                },
                Err(issues) => ProvidersApplyResponse {
                    ok: false,
                    issues,
                    providers,
                },
            };
            serde_json::to_vec(&resp).map_err(|err| err.to_string())
        }
        ProvidersRequest::Save(inputs) => {
            let caller = d.meta().caller;
            if !is_trusted_config_caller(&caller) {
                return Err(format!(
                    "forbidden: caller `{caller}` cannot modify providers config"
                ));
            }
            let existing = current_config()?;
            let resp = match existing.apply_providers(inputs) {
                Ok(next) => {
                    save_config(&next).await?;
                    let providers = next.to_providers().providers;
                    reload_config(next).await?;
                    ProvidersApplyResponse {
                        ok: true,
                        issues: Vec::new(),
                        providers,
                    }
                }
                Err(issues) => ProvidersApplyResponse {
                    ok: false,
                    issues,
                    providers: existing.to_providers().providers,
                },
            };
            serde_json::to_vec(&resp).map_err(|err| err.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_config_caller_allows_only_chat_and_host() {
        assert!(is_trusted_config_caller(
            "ghcr.io/sheason2019/ride-std-chat"
        ));
        assert!(is_trusted_config_caller("host/host"));
        assert!(!is_trusted_config_caller("local/attacker"));
        assert!(!is_trusted_config_caller(
            "ghcr.io/sheason2019/ride-std-agent"
        ));
    }
}
