//! Official Coding Plan provider integrations (Zhipu, Kimi, MiniMax).
//!
//! Each official integration persists only `{ "integration": "<id>", "api_key": "..." }`
//! inside `config.json["providers"]`. Its wire protocol, endpoint URL, and curated
//! model catalog are resolved at runtime from this module, and read/save responses
//! never emit plaintext secrets.

use crate::config::{ProvidersConfig, save_config};
use crate::control;
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_provider::provider::{
    IntegrationAction, IntegrationEntry, IntegrationModel, IntegrationUpdate, IntegrationsRequest,
    IntegrationsResponse, IntegrationsSaveResponse,
};
use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ProviderConfig};
use serde_json::{Value, json};

pub(crate) const INTEGRATIONS_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#integrations";

#[derive(Debug, Clone, Copy)]
pub(crate) struct IntegrationModelSpec {
    pub id: &'static str,
    pub context_length: Option<u32>,
    pub max_output_tokens: u32,
    pub efforts: &'static [Effort],
    pub vision: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct IntegrationSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub api_type: ApiType,
    pub base_url: &'static str,
    pub auth_style: AuthStyle,
    pub models: &'static [IntegrationModelSpec],
}

impl IntegrationSpec {
    pub(crate) fn endpoint(&self, api_key: &str) -> ProviderConfig {
        ProviderConfig {
            api_type: self.api_type,
            base_url: self.base_url.to_string(),
            api_key: api_key.to_string(),
            auth_style: self.auth_style,
        }
    }

    pub(crate) fn exposed_name(&self, model: &IntegrationModelSpec) -> String {
        format!("{}/{}", self.id, model.id)
    }
}

const KIMI_EFFORTS: &[Effort] = &[Effort::Low, Effort::High, Effort::Max];
const MINIMAX_EFFORTS: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

const ZHIPU_MODELS: &[IntegrationModelSpec] = &[
    IntegrationModelSpec {
        id: "glm-5.4",
        context_length: Some(1_048_576),
        max_output_tokens: 131_072,
        efforts: &[],
        vision: true,
    },
    IntegrationModelSpec {
        id: "glm-5.3-flash",
        context_length: Some(1_048_576),
        max_output_tokens: 131_072,
        efforts: &[],
        vision: true,
    },
    IntegrationModelSpec {
        id: "glm-5.2",
        context_length: Some(1_000_000),
        max_output_tokens: 131_072,
        efforts: &[],
        vision: false,
    },
];

const KIMI_MODELS: &[IntegrationModelSpec] = &[
    IntegrationModelSpec {
        id: "k3.2-flash",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "k3.1-pro",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "k3.1-pro-highspeed",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "kimi-for-coding",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
];

const MINIMAX_MODELS: &[IntegrationModelSpec] = &[
    IntegrationModelSpec {
        id: "MiniMax-M4",
        context_length: Some(1_000_000),
        max_output_tokens: 131_072,
        efforts: MINIMAX_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "MiniMax-M3.1-Flash",
        context_length: Some(1_000_000),
        max_output_tokens: 131_072,
        efforts: MINIMAX_EFFORTS,
        vision: true,
    },
];

pub(crate) const OFFICIAL_INTEGRATIONS: &[IntegrationSpec] = &[
    IntegrationSpec {
        id: "zhipu",
        name: "Zhipu (GLM Coding Plan)",
        api_type: ApiType::AnthropicMessages,
        base_url: "https://open.bigmodel.cn/api/anthropic",
        auth_style: AuthStyle::Bearer,
        models: ZHIPU_MODELS,
    },
    IntegrationSpec {
        id: "kimi",
        name: "Kimi (Kimi Code)",
        api_type: ApiType::AnthropicMessages,
        base_url: "https://api.kimi.com/coding",
        auth_style: AuthStyle::Bearer,
        models: KIMI_MODELS,
    },
    IntegrationSpec {
        id: "minimax",
        name: "MiniMax (M Plan)",
        api_type: ApiType::AnthropicMessages,
        base_url: "https://api.minimax.cn/anthropic",
        auth_style: AuthStyle::Bearer,
        models: MINIMAX_MODELS,
    },
];

pub(crate) fn find(id: &str) -> Option<&'static IntegrationSpec> {
    OFFICIAL_INTEGRATIONS.iter().find(|spec| spec.id == id)
}

pub(crate) fn is_reserved_id(name: &str) -> bool {
    find(name).is_some()
}

pub(crate) fn entry_integration_id(provider: &Value) -> Option<&str> {
    provider.get("integration").and_then(Value::as_str)
}

/// Produces a redacted key hint without ever exposing the full secret.
pub(crate) fn mask_secret(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return Some("••••".to_string());
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("{prefix}...{suffix}"))
}

pub(crate) fn list_integrations(cfg: &ProvidersConfig) -> IntegrationsResponse {
    let integrations = OFFICIAL_INTEGRATIONS
        .iter()
        .map(|spec| {
            let key = cfg
                .providers
                .get(spec.id)
                .filter(|val| entry_integration_id(val) == Some(spec.id))
                .and_then(|val| val.get("api_key"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let key_hint = mask_secret(key);
            let configured = key_hint.is_some();
            let models = spec
                .models
                .iter()
                .map(|m| IntegrationModel {
                    name: spec.exposed_name(m),
                    id: m.id.to_string(),
                    context_length: m.context_length,
                    max_output_tokens: m.max_output_tokens,
                    efforts: m.efforts.to_vec(),
                    vision: m.vision,
                })
                .collect();
            IntegrationEntry {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                configured,
                key_hint,
                models,
            }
        })
        .collect();
    IntegrationsResponse { integrations }
}

pub(crate) fn apply_updates(
    existing: &ProvidersConfig,
    updates: Vec<IntegrationUpdate>,
) -> Result<ProvidersConfig, Vec<String>> {
    let mut providers = existing.providers.clone();
    let mut issues = Vec::new();
    for update in updates {
        let Some(spec) = find(&update.id) else {
            issues.push(format!("unknown official integration `{}`", update.id));
            continue;
        };
        match update.action {
            IntegrationAction::Set(raw_key) => {
                let key = raw_key.trim();
                if key.is_empty() {
                    issues.push(format!(
                        "integration `{}` requires a non-empty api_key",
                        spec.id
                    ));
                    continue;
                }
                providers.insert(
                    spec.id.to_string(),
                    json!({
                        "integration": spec.id,
                        "api_key": key,
                    }),
                );
            }
            IntegrationAction::Clear => {
                providers.remove(spec.id);
            }
        }
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    let next = ProvidersConfig { providers };
    let config_issues: Vec<String> = next.issues().into_iter().map(|i| i.message()).collect();
    if config_issues.is_empty() {
        Ok(next)
    } else {
        Err(config_issues)
    }
}

pub(crate) async fn handle_integrations(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: IntegrationsRequest = serde_json::from_slice(&d.payload())
        .map_err(|err| format!("invalid integrations request: {err}"))?;
    match req {
        IntegrationsRequest::Get => {
            let cfg = control::current_config()?;
            let resp = list_integrations(&cfg);
            serde_json::to_vec(&resp).map_err(|err| err.to_string())
        }
        IntegrationsRequest::Save(updates) => {
            let existing = control::current_config()?;
            let resp = match apply_updates(&existing, updates) {
                Ok(next) => {
                    save_config(&next).await?;
                    let view = list_integrations(&next);
                    control::reload_config(next).await?;
                    IntegrationsSaveResponse {
                        ok: true,
                        issues: Vec::new(),
                        integrations: view.integrations,
                    }
                }
                Err(issues) => IntegrationsSaveResponse {
                    ok: false,
                    issues,
                    integrations: list_integrations(&existing).integrations,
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
    fn mask_secret_redacts_short_and_long_keys() {
        assert_eq!(mask_secret(""), None);
        assert_eq!(mask_secret("   "), None);
        assert_eq!(mask_secret("12345678"), Some("••••".into()));
        assert_eq!(
            mask_secret("sk-cp-1234567890abcd"),
            Some("sk-...abcd".into())
        );
    }

    #[test]
    fn list_and_save_integrations_never_expose_plaintext_secret() {
        let initial = ProvidersConfig::default();
        let secret = "sk-zhipu-super-secret-value-9988";
        let updated = apply_updates(
            &initial,
            vec![IntegrationUpdate {
                id: "zhipu".into(),
                action: IntegrationAction::Set(secret.into()),
            }],
        )
        .unwrap();

        let listed = list_integrations(&updated);
        assert_eq!(listed.integrations.len(), 3);
        let zhipu = listed
            .integrations
            .iter()
            .find(|e| e.id == "zhipu")
            .unwrap();
        assert!(zhipu.configured);
        assert_eq!(zhipu.key_hint.as_deref(), Some("sk-...9988"));
        assert!(zhipu.models.iter().any(|m| m.name == "zhipu/glm-5.4"));

        let wire = serde_json::to_string(&listed).unwrap();
        assert!(!wire.contains(secret));

        let cleared = apply_updates(
            &updated,
            vec![IntegrationUpdate {
                id: "zhipu".into(),
                action: IntegrationAction::Clear,
            }],
        )
        .unwrap();
        assert!(!cleared.providers.contains_key("zhipu"));
        let listed_after = list_integrations(&cleared);
        let zhipu_after = listed_after
            .integrations
            .iter()
            .find(|e| e.id == "zhipu")
            .unwrap();
        assert!(!zhipu_after.configured);
        assert_eq!(zhipu_after.key_hint, None);
    }

    #[test]
    fn apply_updates_rejects_unknown_id_and_empty_key() {
        let cfg = ProvidersConfig::default();
        let err = apply_updates(
            &cfg,
            vec![
                IntegrationUpdate {
                    id: "unknown".into(),
                    action: IntegrationAction::Set("sk-123456789".into()),
                },
                IntegrationUpdate {
                    id: "kimi".into(),
                    action: IntegrationAction::Set("   ".into()),
                },
            ],
        )
        .unwrap_err();
        assert!(
            err.iter()
                .any(|m| m.contains("unknown official integration"))
        );
        assert!(err.iter().any(|m| m.contains("non-empty api_key")));
    }
}
