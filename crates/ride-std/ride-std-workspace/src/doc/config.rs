//! Workspace `config.json`: provider endpoints, models, validation and
//! extension-owned settings namespaces.

use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfig {
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    #[serde(default)]
    pub extensions: BTreeMap<String, Value>,
}

impl RideConfig {
    pub fn default_model(&self) -> Option<&str> {
        self.providers
            .values()
            .flat_map(|provider| provider.models.keys())
            .map(String::as_str)
            .next()
    }

    pub fn issues(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (provider_name, provider) in &self.providers {
            if provider_name.trim().is_empty() {
                issues.push(ConfigIssue::ProviderNameEmpty);
            }
            if provider.endpoint.base_url.trim().is_empty() {
                issues.push(ConfigIssue::ProviderBaseUrlEmpty {
                    provider: provider_name.clone(),
                });
            }
            for model_name in provider.models.keys() {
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
            }
        }
        issues
    }

    pub fn model(&self, name: &str) -> Option<(&Provider, &Model)> {
        self.model_with_provider_name(name)
            .map(|(_, provider, model)| (provider, model))
    }

    pub fn model_with_provider_name(&self, name: &str) -> Option<(&str, &Provider, &Model)> {
        self.providers.iter().find_map(|(provider_name, provider)| {
            provider
                .models
                .get(name)
                .map(|model| (provider_name.as_str(), provider, model))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ConfigIssue {
    ProviderNameEmpty,
    ProviderBaseUrlEmpty { provider: String },
    ModelNameEmpty { provider: String },
    ModelNameDuplicate { model: String },
}

impl ConfigIssue {
    pub fn message(&self) -> String {
        match self {
            Self::ProviderNameEmpty => "a provider needs a name".into(),
            Self::ProviderBaseUrlEmpty { provider } => {
                format!("provider `{provider}` has an empty base_url")
            }
            Self::ModelNameEmpty { provider } => {
                format!("a model of provider `{provider}` needs a name")
            }
            Self::ModelNameDuplicate { model } => {
                format!("duplicate model name `{model}` across providers")
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfigPatch {
    #[serde(default)]
    pub providers: Option<BTreeMap<String, Provider>>,
    #[serde(default)]
    pub extensions: Option<BTreeMap<String, Value>>,
}

impl RideConfigPatch {
    pub fn apply(self, base: &mut RideConfig) {
        if let Some(providers) = self.providers {
            base.providers = providers;
        }
        if let Some(extensions) = self.extensions {
            for (namespace, value) in extensions {
                if value.is_null() {
                    base.extensions.remove(&namespace);
                } else {
                    base.extensions.insert(namespace, value);
                }
            }
        }
    }
}

mod effort_names {
    use super::Effort;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(efforts: &[Effort], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(efforts.iter().map(|effort| effort.name()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Effort>, D::Error> {
        Vec::<String>::deserialize(d)?
            .iter()
            .map(|name| {
                Effort::from_name(name)
                    .ok_or_else(|| serde::de::Error::custom(format!("unknown effort `{name}`")))
            })
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct ProviderDisk {
    #[serde(rename = "apiType")]
    api_type: String,
    base_url: String,
    api_key: String,
    #[serde(
        rename = "authHeader",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    auth_header: Option<String>,
    #[serde(default)]
    models: BTreeMap<String, Model>,
}

fn api_type_from_name(name: &str) -> Option<ApiType> {
    match name {
        "openai_chat_complete" => Some(ApiType::OpenaiChatComplete),
        "openai_responses" => Some(ApiType::OpenaiResponses),
        "anthropic_messages" => Some(ApiType::AnthropicMessages),
        _ => None,
    }
}

fn auth_style_from_name(name: Option<&str>) -> Option<AuthStyle> {
    match name {
        None | Some("x_api_key") => Some(AuthStyle::XApiKey),
        Some("bearer") => Some(AuthStyle::Bearer),
        _ => None,
    }
}

impl TryFrom<ProviderDisk> for Provider {
    type Error = String;

    fn try_from(disk: ProviderDisk) -> Result<Self, Self::Error> {
        let api_type = api_type_from_name(&disk.api_type)
            .ok_or_else(|| format!("unknown apiType `{}`", disk.api_type))?;
        let auth_style = auth_style_from_name(disk.auth_header.as_deref()).ok_or_else(|| {
            format!(
                "unknown authHeader `{}`",
                disk.auth_header.as_deref().unwrap_or("")
            )
        })?;
        Ok(Self {
            endpoint: ProviderConfig {
                api_type,
                base_url: disk.base_url,
                api_key: disk.api_key,
                auth_style,
            },
            models: disk.models,
        })
    }
}

impl From<Provider> for ProviderDisk {
    fn from(provider: Provider) -> Self {
        let style = provider.endpoint.auth_style;
        Self {
            api_type: provider.endpoint.api_type.name().into(),
            base_url: provider.endpoint.base_url,
            api_key: provider.endpoint.api_key,
            auth_header: (!style.is_default()).then(|| match style {
                AuthStyle::Bearer => "bearer".into(),
                AuthStyle::XApiKey => "x_api_key".into(),
            }),
            models: provider.models,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ProviderDisk", into = "ProviderDisk")]
pub struct Provider {
    pub endpoint: ProviderConfig,
    #[serde(default)]
    pub models: BTreeMap<String, Model>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Model {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "effort_names")]
    pub effort: Vec<Effort>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<Modality>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
}

impl Model {
    pub fn config(&self, name: &str) -> ModelConfig {
        ModelConfig {
            id: self.id.clone().unwrap_or_else(|| name.to_string()),
            max_output_tokens: self.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
            effort: None,
        }
    }

    pub fn sees_images(&self) -> bool {
        self.input.contains(&Modality::Image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_config_json_round_trips_unchanged() {
        let raw = r#"{
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": "http://localhost:1234",
                    "api_key": "stub",
                    "models": {
                        "small": { "effort": ["low", "xhigh"] }
                    }
                }
            }
        }"#;
        let config: RideConfig = serde_json::from_str(raw).expect("a legacy config");
        let provider = &config.providers["stub"];
        assert_eq!(provider.endpoint.api_type, ApiType::OpenaiChatComplete);
        assert_eq!(provider.endpoint.auth_style, AuthStyle::XApiKey);
        assert_eq!(
            provider.models["small"].effort,
            vec![Effort::Low, Effort::Xhigh]
        );

        let written = serde_json::to_value(&config).expect("serialize");
        let endpoint = &written["providers"]["stub"];
        assert_eq!(
            endpoint["apiType"],
            serde_json::json!("openai_chat_complete")
        );
        assert!(
            endpoint.get("authHeader").is_none(),
            "default style is omitted"
        );
        assert_eq!(
            endpoint["models"]["small"]["effort"],
            serde_json::json!(["low", "xhigh"])
        );
    }

    #[test]
    fn an_unknown_api_type_is_rejected_instead_of_defaulted() {
        let raw = r#"{
            "providers": {
                "stub": {
                    "apiType": "anthropic",
                    "base_url": "http://localhost:1234",
                    "api_key": "stub",
                    "models": {}
                }
            }
        }"#;
        let error = serde_json::from_str::<RideConfig>(raw).expect_err("an invalid config");
        assert!(error.to_string().contains("unknown apiType"), "{error}");
    }
}
