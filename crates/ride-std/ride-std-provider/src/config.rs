//! Provider config (`config.json["providers"]`): custom providers, official
//! integration expansion, validation, write-only secret redaction, model
//! resolution, and `CatalogResponse` projection.

use crate::contract::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
use crate::contract::{
    CatalogResponse, ProviderInput, ProviderModelSpec, ProviderView, ProvidersResponse, PublicModel,
};
use crate::integrations;
use crate::ride::kernel::bus::{self, RequestOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

pub(crate) const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;
const KERNEL_CONFIG_CHANNEL: &str = crate::contract::channels::KERNEL_CONFIG_PROVIDERS;
const KERNEL_CONFIG_RELOAD_CHANNEL: &str = crate::contract::channels::KERNEL_CONFIG_RELOAD;
const SECTION: &str = "providers";

/// The `providers` section inside shared `config.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProvidersConfig {
    #[serde(default)]
    pub providers: BTreeMap<String, Value>,
}

fn active_integration(provider: &Value) -> Option<(&'static integrations::IntegrationSpec, &str)> {
    let integration_id = integrations::entry_integration_id(provider)?;
    let spec = integrations::find(integration_id)?;
    let api_key = provider
        .get("api_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some((spec, api_key))
}

impl ProvidersConfig {
    pub fn resolve_model(&self, name: &str) -> Result<ResolvedModel, String> {
        for (provider_name, provider) in &self.providers {
            if integrations::entry_integration_id(provider).is_some() {
                let Some((spec, api_key)) = active_integration(provider) else {
                    continue;
                };
                for model in spec.models {
                    if integrations::IntegrationSpec::exposed_name(provider_name, model) == name {
                        return Ok(ResolvedModel {
                            endpoint: spec.endpoint(api_key),
                            id: model.id.to_string(),
                            max_output_tokens: model.max_output_tokens,
                            efforts: model.efforts.to_vec(),
                        });
                    }
                }
                continue;
            }
            let Some(model) = provider
                .get("models")
                .and_then(Value::as_object)
                .and_then(|m| m.get(name))
            else {
                continue;
            };
            let ep = endpoint(provider)?;
            return Ok(ResolvedModel {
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
            });
        }
        let available: Vec<String> = self
            .to_catalog()
            .models
            .into_iter()
            .map(|m| m.name)
            .collect();
        if available.is_empty() {
            Err(format!("unknown model `{name}` (no models configured)"))
        } else {
            Err(format!(
                "unknown model `{name}` (available: {})",
                available.join(", ")
            ))
        }
    }

    pub fn to_catalog(&self) -> CatalogResponse {
        let mut models = Vec::new();
        for (provider_name, provider) in &self.providers {
            if integrations::entry_integration_id(provider).is_some() {
                let Some((spec, _)) = active_integration(provider) else {
                    continue;
                };
                for model in spec.models {
                    let efforts = model.efforts.to_vec();
                    let compact_effort = efforts.contains(&Effort::Low).then_some(Effort::Low);
                    models.push(PublicModel {
                        name: integrations::IntegrationSpec::exposed_name(provider_name, model),
                        provider: provider_name.clone(),
                        id: model.id.to_string(),
                        context_length: model.context_length,
                        max_output_tokens: model.max_output_tokens,
                        efforts,
                        compact_effort,
                        vision: model.vision,
                    });
                }
                continue;
            }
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
                    context_length,
                    max_output_tokens,
                    efforts,
                    compact_effort,
                    vision,
                });
            }
        }
        CatalogResponse { models }
    }

    pub fn to_providers(&self) -> ProvidersResponse {
        let mut providers = Vec::new();
        for (name, provider) in &self.providers {
            let api_key = provider
                .get("api_key")
                .and_then(Value::as_str)
                .unwrap_or("");
            let api_key_hint = integrations::mask_secret(api_key);
            let api_key_configured = api_key_hint.is_some();

            if let Some(integration_id) = integrations::entry_integration_id(provider) {
                providers.push(ProviderView {
                    name: name.clone(),
                    integration: Some(integration_id.to_string()),
                    api_type: None,
                    auth_header: None,
                    base_url: None,
                    api_key_configured,
                    api_key_hint,
                    models: BTreeMap::new(),
                });
                continue;
            }

            let auth_header = provider
                .get("authHeader")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut models = BTreeMap::new();
            if let Some(raw_models) = provider.get("models").and_then(Value::as_object) {
                for (model_name, model_val) in raw_models {
                    models.insert(model_name.clone(), parse_provider_model_spec(model_val));
                }
            }
            providers.push(ProviderView {
                name: name.clone(),
                integration: None,
                api_type: provider
                    .get("apiType")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                auth_header,
                base_url: provider
                    .get("base_url")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                api_key_configured,
                api_key_hint,
                models,
            });
        }
        ProvidersResponse {
            integrations: integrations::descriptors(),
            providers,
        }
    }

    pub fn apply_providers(
        &self,
        inputs: Vec<ProviderInput>,
    ) -> Result<ProvidersConfig, Vec<String>> {
        let mut next_providers = BTreeMap::new();
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for input in inputs {
            let name = input.name.trim().to_string();
            if name.is_empty() {
                issues.push(ConfigIssue::ProviderNameEmpty.message());
                continue;
            }
            if !seen.insert(name.clone()) {
                issues.push(format!("duplicate provider name `{name}`"));
                continue;
            }
            let existing_key = self
                .providers
                .get(&name)
                .and_then(|val| val.get("api_key"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let resolved_key = if input.clear_api_key {
                None
            } else if let Some(new_key) = input
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(new_key.to_string())
            } else {
                existing_key.map(str::to_string)
            };

            let mut obj = Map::new();
            if let Some(integration_id) = input
                .integration
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert(
                    "integration".into(),
                    Value::String(integration_id.to_string()),
                );
                if let Some(key) = resolved_key {
                    obj.insert("api_key".into(), Value::String(key));
                }
                next_providers.insert(name, Value::Object(obj));
                continue;
            }

            obj.insert(
                "apiType".into(),
                Value::String(input.api_type.unwrap_or_default()),
            );
            if let Some(auth) = input
                .auth_header
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("authHeader".into(), Value::String(auth.to_string()));
            }
            obj.insert(
                "base_url".into(),
                Value::String(input.base_url.unwrap_or_default()),
            );
            if let Some(key) = resolved_key {
                obj.insert("api_key".into(), Value::String(key));
            }
            let mut models_obj = Map::new();
            for (model_name, spec) in input.models {
                models_obj.insert(model_name, serialize_provider_model_spec(&spec));
            }
            if !models_obj.is_empty() {
                obj.insert("models".into(), Value::Object(models_obj));
            }
            next_providers.insert(name, Value::Object(obj));
        }

        let next = ProvidersConfig {
            providers: next_providers,
        };
        issues.extend(next.issues().into_iter().map(|i| i.message()));
        if issues.is_empty() {
            Ok(next)
        } else {
            Err(issues)
        }
    }

    pub fn issues(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for (provider_name, provider) in &self.providers {
            if provider_name.trim().is_empty() {
                issues.push(ConfigIssue::ProviderNameEmpty);
                continue;
            }
            if let Some(integration_id) = integrations::entry_integration_id(provider) {
                let Some(spec) = integrations::find(integration_id) else {
                    issues.push(ConfigIssue::ProviderInvalidEndpoint {
                        provider: provider_name.clone(),
                        reason: format!("unknown official integration `{integration_id}`"),
                    });
                    continue;
                };
                let api_key = provider
                    .get("api_key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if api_key.is_empty() {
                    issues.push(ConfigIssue::ProviderInvalidEndpoint {
                        provider: provider_name.clone(),
                        reason: "integration api_key must not be empty".into(),
                    });
                    continue;
                }
                for model in spec.models {
                    let exposed = integrations::IntegrationSpec::exposed_name(provider_name, model);
                    if !seen.insert(exposed.clone()) {
                        issues.push(ConfigIssue::ModelNameDuplicate { model: exposed });
                    }
                }
                continue;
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
                        if !seen.insert(model_name.clone()) {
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

fn parse_provider_model_spec(model: &Value) -> ProviderModelSpec {
    let string_list = |key: &str| {
        model
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    ProviderModelSpec {
        id: model
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        context_length: model
            .get("context_length")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        max_output_tokens: model
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        input: string_list("input"),
        effort: string_list("effort"),
    }
}

fn serialize_provider_model_spec(spec: &ProviderModelSpec) -> Value {
    let mut obj = Map::new();
    if let Some(id) = spec.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("id".into(), Value::String(id.to_string()));
    }
    if let Some(ctx) = spec.context_length {
        obj.insert("context_length".into(), json!(ctx));
    }
    if let Some(max_out) = spec.max_output_tokens {
        obj.insert("max_output_tokens".into(), json!(max_out));
    }
    if !spec.input.is_empty() {
        obj.insert("input".into(), json!(spec.input));
    }
    if !spec.effort.is_empty() {
        obj.insert("effort".into(), json!(spec.effort));
    }
    Value::Object(obj)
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

async fn config_request(channel: &str, body: Value) -> Result<Value, String> {
    let payload = serde_json::to_vec(&body).map_err(|err| err.to_string())?;
    let raw = bus::request(
        channel.to_string(),
        payload,
        RequestOptions {
            node: crate::ride::kernel::bus::RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|err| err.to_string())
}

pub(crate) async fn load_config() -> Result<ProvidersConfig, String> {
    let value = config_request(KERNEL_CONFIG_CHANNEL, json!({ "op": "get" })).await?;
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
    let _ = config_request(
        KERNEL_CONFIG_CHANNEL,
        json!({
            "op": "set",
            "value": &config.providers,
        }),
    )
    .await?;
    Ok(())
}

pub(crate) async fn reload_shared_config() -> Result<ProvidersConfig, String> {
    let _ = config_request(KERNEL_CONFIG_RELOAD_CHANNEL, json!({})).await?;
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
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].compact_effort, Some(Effort::Low));
        assert!(catalog.models[0].vision);
        let serialized = serde_json::to_string(&catalog).unwrap();
        assert!(!serialized.contains("super-secret-key"));
        assert!(!serialized.contains("http://localhost:1234"));
    }

    #[test]
    fn resolve_model_reports_available_models_without_case_fallback() {
        let raw = r#"{
            "providers": {
                "zhipu": {
                    "apiType": "openai_chat_complete",
                    "base_url": "http://localhost:1234",
                    "api_key": "k",
                    "models": {
                        "glm-5.3-flash": {},
                        "glm-5.4": {}
                    }
                }
            }
        }"#;
        let cfg: ProvidersConfig = serde_json::from_str(raw).unwrap();
        let err = cfg.resolve_model("GLM-5.3-flash").unwrap_err();
        assert!(err.contains("unknown model `GLM-5.3-flash`"), "{err}");
        assert!(err.contains("glm-5.3-flash"), "{err}");
        assert!(err.contains("glm-5.4"), "{err}");

        let empty = ProvidersConfig::default();
        let empty_err = empty.resolve_model("glm-5.4").unwrap_err();
        assert!(empty_err.contains("no models configured"), "{empty_err}");
    }

    #[test]
    fn expands_official_integrations_into_catalog_and_resolves_endpoint() {
        let raw = r#"{
            "providers": {
                "kimi": {
                    "integration": "kimi",
                    "api_key": "sk-kimi-secret-123456"
                },
                "minimax": {
                    "integration": "minimax",
                    "api_key": "sk-cp-minimax-secret-7788"
                }
            }
        }"#;
        let cfg: ProvidersConfig = serde_json::from_str(raw).unwrap();
        assert!(cfg.issues().is_empty());

        let resolved = cfg.resolve_model("kimi/k3.2-flash").unwrap();
        assert_eq!(resolved.id, "k3.2-flash");
        assert_eq!(resolved.endpoint.api_type, ApiType::AnthropicMessages);
        assert_eq!(resolved.endpoint.base_url, "https://api.kimi.com/coding");
        assert_eq!(resolved.endpoint.auth_style, AuthStyle::Bearer);
        assert_eq!(resolved.endpoint.api_key, "sk-kimi-secret-123456");
        assert_eq!(
            resolved.model_config(Some(Effort::High)).effort,
            Some(Effort::High)
        );

        let mm = cfg.resolve_model("minimax/MiniMax-M4").unwrap();
        assert_eq!(mm.id, "MiniMax-M4");
        assert_eq!(mm.endpoint.base_url, "https://api.minimax.cn/anthropic");

        let catalog = cfg.to_catalog();
        assert!(catalog.models.iter().any(|m| m.name == "kimi/k3.2-flash"));
        assert!(
            catalog
                .models
                .iter()
                .any(|m| m.name == "minimax/MiniMax-M4" && m.vision)
        );
        let wire = serde_json::to_string(&catalog).unwrap();
        assert!(!wire.contains("sk-kimi-secret-123456"));
        assert!(!wire.contains("sk-cp-minimax-secret-7788"));
    }

    #[test]
    fn unified_providers_redacts_secrets_and_supports_custom_and_integration_entries() {
        let secret = "sk-custom-secret-key-9999";
        let int_secret = "sk-zhipu-integration-8888";
        let initial = ProvidersConfig {
            providers: BTreeMap::from([
                (
                    "zhipu-work".into(),
                    json!({ "integration": "zhipu", "api_key": int_secret }),
                ),
                (
                    "openai".into(),
                    json!({
                        "apiType": "openai_responses",
                        "base_url": "https://api.openai.com/v1",
                        "api_key": secret,
                        "models": {
                            "gpt-5": {
                                "context_length": 128000,
                                "max_output_tokens": 8192,
                                "input": ["text", "image"],
                                "effort": ["low", "high"]
                            }
                        }
                    }),
                ),
            ]),
        };

        let view = initial.to_providers();
        assert_eq!(view.integrations.len(), 3);
        assert_eq!(view.providers.len(), 2);
        let zhipu = view
            .providers
            .iter()
            .find(|p| p.name == "zhipu-work")
            .unwrap();
        assert_eq!(zhipu.integration.as_deref(), Some("zhipu"));
        assert_eq!(zhipu.api_type, None);
        assert_eq!(zhipu.base_url, None);
        assert!(zhipu.api_key_configured);
        assert_eq!(zhipu.api_key_hint.as_deref(), Some("sk-...8888"));

        let openai = view.providers.iter().find(|p| p.name == "openai").unwrap();
        assert_eq!(openai.integration, None);
        assert_eq!(openai.api_type.as_deref(), Some("openai_responses"));
        assert!(openai.api_key_configured);
        assert_eq!(openai.api_key_hint.as_deref(), Some("sk-...9999"));

        let wire = serde_json::to_string(&view).unwrap();
        assert!(!wire.contains(secret));
        assert!(!wire.contains(int_secret));

        // Saving with blank api_key preserves both custom and integration keys,
        // and custom-named integration providers resolve models under their provider name.
        let updated = initial
            .apply_providers(vec![
                ProviderInput {
                    name: "zhipu-work".into(),
                    integration: Some("zhipu".into()),
                    api_type: None,
                    auth_header: None,
                    base_url: None,
                    api_key: None,
                    clear_api_key: false,
                    models: BTreeMap::new(),
                },
                ProviderInput {
                    name: "openai".into(),
                    integration: None,
                    api_type: Some("openai_responses".into()),
                    auth_header: None,
                    base_url: Some("https://api.openai.com/v2".into()),
                    api_key: None,
                    clear_api_key: false,
                    models: BTreeMap::from([(
                        "gpt-5".into(),
                        ProviderModelSpec {
                            id: None,
                            context_length: Some(128000),
                            max_output_tokens: Some(8192),
                            input: vec!["text".into()],
                            effort: vec!["low".into()],
                        },
                    )]),
                },
            ])
            .unwrap();
        assert_eq!(
            updated.resolve_model("gpt-5").unwrap().endpoint.api_key,
            secret
        );
        let zhipu_model = updated.resolve_model("zhipu-work/glm-5.4").unwrap();
        assert_eq!(zhipu_model.endpoint.api_key, int_secret);
        assert_eq!(zhipu_model.id, "glm-5.4");
        assert!(
            updated
                .to_catalog()
                .models
                .iter()
                .any(|m| m.name == "zhipu-work/glm-5.4" && m.provider == "zhipu-work")
        );

        // Removing the integration and explicitly clearing the custom key updates both.
        let cleared = updated
            .apply_providers(vec![ProviderInput {
                name: "openai".into(),
                integration: None,
                api_type: Some("openai_responses".into()),
                auth_header: None,
                base_url: Some("https://api.openai.com/v2".into()),
                api_key: None,
                clear_api_key: true,
                models: BTreeMap::new(),
            }])
            .unwrap();
        let after_view = cleared.to_providers();
        assert_eq!(after_view.providers.len(), 1);
        assert!(!after_view.providers[0].api_key_configured);
        assert_eq!(after_view.providers[0].api_key_hint, None);
    }

    #[test]
    fn apply_providers_validates_integration_keys_and_custom_specs() {
        let base = ProvidersConfig::default();
        let issues = base
            .apply_providers(vec![
                ProviderInput {
                    name: "my-kimi".into(),
                    integration: Some("kimi".into()),
                    api_type: None,
                    auth_header: None,
                    base_url: None,
                    api_key: Some("   ".into()),
                    clear_api_key: false,
                    models: BTreeMap::new(),
                },
                ProviderInput {
                    name: "bad-preset".into(),
                    integration: Some("nonexistent".into()),
                    api_type: None,
                    auth_header: None,
                    base_url: None,
                    api_key: Some("sk-123".into()),
                    clear_api_key: false,
                    models: BTreeMap::new(),
                },
                ProviderInput {
                    name: "custom".into(),
                    integration: None,
                    api_type: Some("bogus".into()),
                    auth_header: None,
                    base_url: Some("".into()),
                    api_key: None,
                    clear_api_key: false,
                    models: BTreeMap::from([(
                        "m1".into(),
                        ProviderModelSpec {
                            id: None,
                            context_length: Some(0),
                            max_output_tokens: None,
                            input: vec!["audio".into()],
                            effort: vec!["turbo".into()],
                        },
                    )]),
                },
            ])
            .unwrap_err();
        assert!(
            issues
                .iter()
                .any(|s| s.contains("integration api_key must not be empty"))
        );
        assert!(
            issues
                .iter()
                .any(|s| s.contains("unknown official integration `nonexistent`"))
        );
        assert!(issues.iter().any(|s| s.contains("empty base_url")));
        assert!(issues.iter().any(|s| s.contains("context_length")));
        assert!(
            issues
                .iter()
                .any(|s| s.contains("invalid `input` value `audio`"))
        );
        assert!(
            issues
                .iter()
                .any(|s| s.contains("invalid `effort` value `turbo`"))
        );
    }

    #[test]
    fn unknown_integration_id_is_flagged_by_issues_and_ignored_by_catalog() {
        let cfg: ProvidersConfig = serde_json::from_str(
            r#"{
                "providers": {
                    "alias": {
                        "integration": "nonexistent",
                        "api_key": "sk-123456789"
                    }
                }
            }"#,
        )
        .unwrap();
        let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
        assert!(
            issues
                .iter()
                .any(|s| s.contains("unknown official integration `nonexistent`"))
        );
        assert!(cfg.to_catalog().models.is_empty());
    }
}
