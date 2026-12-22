//! Provider config (`config.json["providers"]`): schema, validation, patch
//! semantics, model resolution, and `CatalogResponse` projection.

use crate::ride::kernel::bus::{self, RequestOptions};
use crate::ride::std_provider::provider::{CatalogResponse, PublicModel};
use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub(crate) const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;
const KERNEL_CONFIG_CHANNEL: &str = "host/kernel#config";
const SECTION: &str = "providers";

/// The `providers` section inside shared `config.json`, wrapped to preserve
/// the L2 HTTP/RPC shape `{ "providers": { ... } }`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProvidersConfig {
    #[serde(default)]
    pub providers: BTreeMap<String, Value>,
}

impl ProvidersConfig {
    pub fn default_model(&self) -> Option<&str> {
        self.models().next().map(|(name, _)| name)
    }

    pub fn models(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.providers.values().flat_map(|provider| {
            provider
                .get("models")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, model)| (name.as_str(), model))
        })
    }

    pub fn resolve_model(&self, name: &str) -> Result<ResolvedModel, String> {
        let (provider_name, model) = self
            .providers
            .iter()
            .find_map(|(pn, provider)| {
                provider
                    .get("models")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(name))
                    .map(|m| (pn.as_str(), m))
            })
            .ok_or_else(|| format!("unknown model `{name}`"))?;
        let provider = self
            .providers
            .get(provider_name)
            .ok_or_else(|| format!("unknown model `{name}`"))?;
        let ep = endpoint(provider)?;
        Ok(ResolvedModel {
            endpoint: ep,
            id: model
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .to_string(),
            max_output_tokens: model
                .get("max_output_tokens")
                .and_then(Value::as_u64)
                .and_then(|count| u32::try_from(count).ok())
                .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
            efforts: model_efforts(model),
        })
    }

    pub fn to_catalog(&self) -> CatalogResponse {
        let default_model = self.default_model().map(str::to_string);
        let mut models = Vec::new();
        for (provider_name, provider) in &self.providers {
            let Some(entries) = provider.get("models").and_then(Value::as_object) else {
                continue;
            };
            for (model_name, model) in entries {
                let efforts = model_efforts(model);
                let compact_effort = efforts.contains(&Effort::Low).then_some(Effort::Low);
                let max_output_tokens = model
                    .get("max_output_tokens")
                    .and_then(Value::as_u64)
                    .and_then(|count| u32::try_from(count).ok())
                    .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
                let context_length = model
                    .get("context_length")
                    .and_then(Value::as_u64)
                    .and_then(|count| u32::try_from(count).ok());
                let vision = model
                    .get("input")
                    .and_then(Value::as_array)
                    .is_some_and(|inputs| inputs.iter().any(|input| input == "image"));
                let id = model
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(model_name)
                    .to_string();
                models.push(PublicModel {
                    name: model_name.clone(),
                    provider: provider_name.clone(),
                    id,
                    is_default: default_model.as_deref() == Some(model_name.as_str()),
                    context_length,
                    max_output_tokens,
                    efforts,
                    compact_effort,
                    vision,
                });
            }
        }
        CatalogResponse {
            default_model,
            models,
        }
    }

    pub fn issues(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for (provider_name, provider) in &self.providers {
            if provider_name.trim().is_empty() {
                issues.push(ConfigIssue::ProviderNameEmpty);
            }
            let endpoint_url = provider
                .get("base_url")
                .and_then(Value::as_str)
                .unwrap_or("");
            if endpoint_url.trim().is_empty() {
                issues.push(ConfigIssue::ProviderBaseUrlEmpty {
                    provider: provider_name.clone(),
                });
            } else if let Err(reason) = endpoint(provider) {
                issues.push(ConfigIssue::ProviderInvalidEndpoint {
                    provider: provider_name.clone(),
                    reason,
                });
            }
            match provider.get("models") {
                None | Some(Value::Null) => {}
                Some(Value::Object(models)) => {
                    for (model_name, model) in models {
                        if model_name.trim().is_empty() {
                            issues.push(ConfigIssue::ModelNameEmpty {
                                provider: provider_name.clone(),
                            });
                        }
                        if !seen.insert(model_name.as_str()) {
                            issues.push(ConfigIssue::ModelNameDuplicate {
                                model: model_name.clone(),
                            });
                        }
                        validate_model_spec(provider_name, model_name, model, &mut issues);
                    }
                }
                Some(_) => {
                    issues.push(ConfigIssue::ModelFieldInvalid {
                        provider: provider_name.clone(),
                        model: "*".into(),
                        reason: "models must be a JSON object".into(),
                    });
                }
            }
        }
        issues
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedModel {
    pub endpoint: ProviderConfig,
    pub id: String,
    pub max_output_tokens: u32,
    pub efforts: Vec<Effort>,
}

impl ResolvedModel {
    pub fn model_config(&self, effort: Option<Effort>) -> ModelConfig {
        ModelConfig {
            id: self.id.clone(),
            max_output_tokens: self.max_output_tokens,
            effort: effort.filter(|e| self.efforts.contains(e)),
        }
    }
}

fn endpoint(provider: &Value) -> Result<ProviderConfig, String> {
    let field = |name: &str| {
        provider
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let api_type = match field("apiType") {
        "openai_chat_complete" => ApiType::OpenaiChatComplete,
        "openai_responses" => ApiType::OpenaiResponses,
        "anthropic_messages" => ApiType::AnthropicMessages,
        other => return Err(format!("unknown apiType `{other}`")),
    };
    let auth_style = match provider.get("authHeader").and_then(Value::as_str) {
        None | Some("" | "x_api_key") => AuthStyle::XApiKey,
        Some("bearer") => AuthStyle::Bearer,
        Some(other) => return Err(format!("unknown authHeader `{other}`")),
    };
    Ok(ProviderConfig {
        api_type,
        base_url: field("base_url").to_string(),
        api_key: field("api_key").to_string(),
        auth_style,
    })
}

fn model_efforts(model: &Value) -> Vec<Effort> {
    model
        .get("effort")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(effort_from_name)
        .collect()
}

pub fn effort_from_name(name: &str) -> Option<Effort> {
    Some(match name {
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        "xhigh" => Effort::Xhigh,
        "max" => Effort::Max,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigIssue {
    ProviderNameEmpty,
    ProviderBaseUrlEmpty {
        provider: String,
    },
    ProviderInvalidEndpoint {
        provider: String,
        reason: String,
    },
    ModelNameEmpty {
        provider: String,
    },
    ModelNameDuplicate {
        model: String,
    },
    ModelFieldInvalid {
        provider: String,
        model: String,
        reason: String,
    },
}

impl ConfigIssue {
    pub fn message(&self) -> String {
        match self {
            Self::ProviderNameEmpty => "a provider needs a name".into(),
            Self::ProviderBaseUrlEmpty { provider } => {
                format!("provider `{provider}` has an empty base_url")
            }
            Self::ProviderInvalidEndpoint { provider, reason } => {
                format!("provider `{provider}`: {reason}")
            }
            Self::ModelNameEmpty { provider } => {
                format!("a model of provider `{provider}` needs a name")
            }
            Self::ModelNameDuplicate { model } => {
                format!("duplicate model name `{model}` across providers")
            }
            Self::ModelFieldInvalid {
                provider,
                model,
                reason,
            } => format!("provider `{provider}` model `{model}`: {reason}"),
        }
    }
}

fn validate_model_spec(
    provider: &str,
    model_name: &str,
    model: &Value,
    issues: &mut Vec<ConfigIssue>,
) {
    let push = |issues: &mut Vec<ConfigIssue>, reason: String| {
        issues.push(ConfigIssue::ModelFieldInvalid {
            provider: provider.to_string(),
            model: model_name.to_string(),
            reason,
        });
    };
    let Some(obj) = model.as_object() else {
        push(issues, "entry must be a JSON object".into());
        return;
    };
    if let Some(id) = obj.get("id")
        && !id.is_null()
        && !id.is_string()
    {
        push(issues, "`id` must be a string".into());
    }
    for key in ["context_length", "max_output_tokens"] {
        if let Some(val) = obj.get(key)
            && !val.is_null()
        {
            let valid = val
                .as_u64()
                .is_some_and(|n| (1..=u64::from(u32::MAX)).contains(&n));
            if !valid {
                push(
                    issues,
                    format!("`{key}` must be an integer between 1 and {}", u32::MAX),
                );
            }
        }
    }
    for (key, allowed) in [
        ("input", &["text", "image"][..]),
        ("effort", &["low", "medium", "high", "xhigh", "max"][..]),
    ] {
        if let Some(val) = obj.get(key)
            && !val.is_null()
        {
            let Some(arr) = val.as_array() else {
                push(issues, format!("`{key}` must be an array of strings"));
                continue;
            };
            for item in arr {
                match item.as_str() {
                    Some(s) if allowed.contains(&s) => {}
                    Some(s) => push(issues, format!("invalid `{key}` value `{s}`")),
                    None => push(issues, format!("`{key}` items must be strings")),
                }
            }
        }
    }
}

async fn config_request(body: Value) -> Result<Value, String> {
    let payload = serde_json::to_vec(&body).map_err(|err| err.to_string())?;
    let raw = bus::request(
        KERNEL_CONFIG_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: crate::ride::kernel::bus::RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|err| err.to_string())
}

pub(crate) async fn load_config() -> Result<ProvidersConfig, String> {
    let value = config_request(json!({ "op": "get", "section": SECTION })).await?;
    if value.is_null() {
        return Ok(ProvidersConfig::default());
    }
    if !value.is_object() {
        return Err(format!("config section `{SECTION}` must be a JSON object"));
    }
    let providers: BTreeMap<String, Value> =
        serde_json::from_value(value).map_err(|err| err.to_string())?;
    Ok(ProvidersConfig { providers })
}

pub(crate) async fn save_config(config: &ProvidersConfig) -> Result<(), String> {
    let _ = config_request(json!({
        "op": "set",
        "section": SECTION,
        "value": &config.providers,
    }))
    .await?;
    Ok(())
}

pub(crate) async fn reload_shared_config() -> Result<ProvidersConfig, String> {
    let _ = config_request(json!({ "op": "reload" })).await?;
    load_config().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_model_and_strips_secrets_from_catalog() {
        let raw = r#"{
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": "http://localhost:1234",
                    "api_key": "super-secret-key",
                    "models": {
                        "small": {
                            "id": "gpt-small",
                            "effort": ["low", "xhigh"],
                            "context_length": 128000,
                            "input": ["text", "image"]
                        }
                    }
                }
            }
        }"#;
        let cfg: ProvidersConfig = serde_json::from_str(raw).unwrap();
        let resolved = cfg.resolve_model("small").unwrap();
        assert_eq!(resolved.endpoint.api_key, "super-secret-key");
        assert_eq!(
            resolved.model_config(Some(Effort::Low)).effort,
            Some(Effort::Low)
        );
        assert_eq!(resolved.model_config(Some(Effort::Max)).effort, None);

        let catalog = cfg.to_catalog();
        assert_eq!(catalog.default_model.as_deref(), Some("small"));
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].compact_effort, Some(Effort::Low));
        assert!(catalog.models[0].vision);
        let serialized = serde_json::to_string(&catalog).unwrap();
        assert!(!serialized.contains("super-secret-key"));
        assert!(!serialized.contains("http://localhost:1234"));
    }
}
