//! Ride's `config.json`: the providers a workspace's agents may call, and a
//! namespace of extension-owned settings. The core knows only the provider
//! vocabulary; media, sources and every future facility live under
//! `extensions`, owned by the optional bundle that serves them. How a daemon
//! serves the workspace is the daemon's own configuration, not this file's.

use crate::wit::ride::std_provider::types::{
    ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The answer budget of a model whose config names none.
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfig {
    /// Keyed by the name the config gives each provider.
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    /// Settings owned by optional bundles, keyed by namespace. The core never
    /// interprets a namespace — it only carries and patches the JSON.
    #[serde(default)]
    pub extensions: BTreeMap<String, Value>,
}

impl RideConfig {
    /// Read one extension namespace as its owner's type, defaulting when the
    /// namespace is absent or a screen wrote a shape the owner cannot read.
    pub fn extension<T: Default + serde::de::DeserializeOwned>(&self, namespace: &str) -> T {
        self.extensions
            .get(namespace)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    /// Write one extension namespace from its owner's type.
    pub fn set_extension<T: Serialize>(
        &mut self,
        namespace: &str,
        value: &T,
    ) -> Result<(), String> {
        let value = serde_json::to_value(value).map_err(|err| err.to_string())?;
        self.extensions.insert(namespace.to_string(), value);
        Ok(())
    }
}

/// One thing wrong with a config, as a code a screen localizes and the
/// names it concerns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ConfigIssue {
    ProviderNameEmpty,
    ProviderBaseUrlEmpty { provider: String },
    ModelNameEmpty { provider: String },
    ModelNameDuplicate { model: String },
}

impl ConfigIssue {
    /// The issue in the workspace's own words, for a terminal or a daemon
    /// answer.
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

/// A part of a workspace's config, as a client edits it: what it names is
/// what it changes; what it leaves out keeps the daemon's value, so a screen
/// that knows only some sections cannot erase the rest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfigPatch {
    #[serde(default)]
    pub providers: Option<BTreeMap<String, Provider>>,
    /// Extension namespaces merge by top-level key: an explicit `null`
    /// deletes that namespace, any other value replaces it. Namespaces the
    /// patch does not mention are never touched.
    #[serde(default)]
    pub extensions: Option<BTreeMap<String, Value>>,
}

impl RideConfigPatch {
    /// Writes what the patch names over `base`, leaving the rest as it was.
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

impl RideConfig {
    /// The model an agent runs on when it names none: the first the config
    /// lists.
    pub fn default_model(&self) -> Option<&str> {
        self.providers
            .values()
            .flat_map(|provider| provider.models.keys())
            .map(String::as_str)
            .next()
    }

    /// Everything that keeps this config from serving: the one list a form,
    /// a daemon answer and a test all read.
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
}

/// Effort names on disk are the lower-case spellings the API uses, while
/// the WIT enum's derived serde uses PascalCase. Confine the conversion to
/// this serde boundary so `config.json` stays byte-compatible.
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

/// The on-disk shape of one provider. The generated `ProviderConfig` cannot
/// carry the old serde renames, so this is the one place that speaks the
/// original `config.json` vocabulary.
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
    /// Keyed by the name the workspace knows each model by.
    #[serde(default)]
    pub models: BTreeMap<String, Model>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// The name the endpoint knows the model by, when it differs from the
    /// workspace's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The context window, in tokens. A model without one is compacted only
    /// when asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// The thinking efforts the endpoint accepts, lowest first. A model
    /// without any leaves thinking to the endpoint entirely.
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

impl RideConfig {
    /// The provider serving a model, and the model, by the workspace's name for
    /// it.
    pub fn model(&self, name: &str) -> Option<(&Provider, &Model)> {
        self.model_with_provider_name(name)
            .map(|(_, provider, model)| (provider, model))
    }

    /// The provider name, provider, and model for `name`.
    pub fn model_with_provider_name(&self, name: &str) -> Option<(&str, &Provider, &Model)> {
        self.providers.iter().find_map(|(provider_name, provider)| {
            provider
                .models
                .get(name)
                .map(|model| (provider_name.as_str(), provider, model))
        })
    }
}

impl Model {
    /// The model as its endpoint is asked for it.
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

/// The file a client exports its settings as: the workspace's config inside
/// a small envelope naming what it is. One definition, shared by every shell.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsFile {
    pub schema: u32,
    pub kind: String,
    pub exported_at: String,
    pub config: RideConfig,
}

const SETTINGS_SCHEMA: u32 = 1;
const SETTINGS_KIND: &str = "settings";

impl SettingsFile {
    pub fn of(config: RideConfig) -> Self {
        Self {
            schema: SETTINGS_SCHEMA,
            kind: SETTINGS_KIND.into(),
            exported_at: chrono::Utc::now().to_rfc3339(),
            config,
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| err.to_string())
    }

    pub fn parse(raw: &str) -> Result<RideConfig, String> {
        let file: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        if file.schema != SETTINGS_SCHEMA || file.kind != SETTINGS_KIND {
            return Err("this is not a Ride settings file".into());
        }
        Ok(file.config)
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
