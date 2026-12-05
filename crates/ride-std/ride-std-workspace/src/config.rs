//! Workspace `config.json`: schema, validation, patch semantics, `ModelEntry`
//! projection for the `models` stream, and `host_fs` read/write helpers.

use crate::error::RideError;
use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::RwLock;

const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

/// `config.json`, as it is read and written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfig {
    /// One entry per provider, each holding its endpoint and its models.
    #[serde(default)]
    pub providers: BTreeMap<String, Value>,
    /// One entry per extension that owns a settings namespace.
    #[serde(default)]
    pub extensions: BTreeMap<String, Value>,
}

impl RideConfig {
    /// The first model any provider offers: what an agent created without a
    /// model runs on.
    pub fn default_model(&self) -> Option<&str> {
        self.models().next().map(|(name, _)| name)
    }

    /// Every model any provider serves, by name and the entry that declares it.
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

    /// The model `name` names, wherever a provider declares it.
    pub fn model(&self, name: &str) -> Option<&Value> {
        self.models()
            .find(|(held, _)| *held == name)
            .map(|(_, model)| model)
    }

    pub fn context_window_of(&self, name: Option<&str>) -> Option<u32> {
        self.resolve_model(name?)
            .ok()
            .and_then(|r| r.context_length)
    }

    pub fn resolve_model(&self, name: &str) -> Result<ResolvedModel, RideError> {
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
            .ok_or_else(|| {
                RideError::agent("unknown_model", format!("unknown model `{name}`"), 400)
            })?;
        let provider = self.providers.get(provider_name).ok_or_else(|| {
            RideError::agent("unknown_model", format!("unknown model `{name}`"), 400)
        })?;
        let ep = endpoint(provider).map_err(|err| RideError::agent("unknown_model", err, 400))?;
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
            context_length: model
                .get("context_length")
                .and_then(Value::as_u64)
                .and_then(|count| u32::try_from(count).ok()),
            efforts: model_efforts(model),
            sees_images: model
                .get("input")
                .and_then(Value::as_array)
                .is_some_and(|inputs| inputs.iter().any(|input| input == "image")),
        })
    }

    pub fn check_model(&self, model: Option<&str>) -> Result<(), RideError> {
        if let Some(model) = model {
            self.resolve_model(model)?;
        }
        Ok(())
    }

    pub fn check_effort(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Option<Effort>, RideError> {
        let Some(effort) = effort else {
            return Ok(None);
        };
        let parsed = effort_from_name(effort).ok_or_else(|| RideError::Usage {
            usage: format!("unknown effort `{effort}`; use low, medium, high, xhigh, or max"),
        })?;
        let accepted = model
            .and_then(|name| self.resolve_model(name).ok())
            .map(|resolved| resolved.efforts)
            .unwrap_or_default();
        if accepted.is_empty() {
            return Err(RideError::Usage {
                usage: format!(
                    "model `{}` has no thinking effort to set",
                    model.unwrap_or("none")
                ),
            });
        }
        if !accepted.contains(&parsed) {
            let accepted = accepted
                .iter()
                .map(|e| effort_name(*e))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(RideError::Usage {
                usage: format!(
                    "model `{}` accepts effort {accepted}, not `{}`",
                    model.unwrap_or("none"),
                    effort_name(parsed)
                ),
            });
        }
        Ok(Some(parsed))
    }

    /// Everything wrong with the file, in reading order.
    pub fn issues(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for (provider_name, provider) in &self.providers {
            if provider_name.trim().is_empty() {
                issues.push(ConfigIssue::ProviderNameEmpty);
            }
            let endpoint = provider
                .get("base_url")
                .and_then(Value::as_str)
                .unwrap_or("");
            if endpoint.trim().is_empty() {
                issues.push(ConfigIssue::ProviderBaseUrlEmpty {
                    provider: provider_name.clone(),
                });
            }
            let models = provider.get("models").and_then(Value::as_object);
            for model_name in models.into_iter().flat_map(Map::keys) {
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

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedModel {
    pub endpoint: ProviderConfig,
    pub id: String,
    pub max_output_tokens: u32,
    pub context_length: Option<u32>,
    pub efforts: Vec<Effort>,
    pub sees_images: bool,
}

impl ResolvedModel {
    pub fn model_config(&self, effort: Option<&str>) -> ModelConfig {
        ModelConfig {
            id: self.id.clone(),
            max_output_tokens: self.max_output_tokens,
            effort: effort
                .and_then(effort_from_name)
                .filter(|e| self.efforts.contains(e)),
        }
    }

    pub fn compact_effort(&self) -> Option<Effort> {
        self.efforts.contains(&Effort::Low).then_some(Effort::Low)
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
        None | Some("x_api_key") => AuthStyle::XApiKey,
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

pub fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

/// Partial config update: overwrites named sections and removes `null`
/// extension namespaces.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfigPatch {
    #[serde(default)]
    pub providers: Option<BTreeMap<String, Value>>,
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

/// One model a config serves, as the `models` stream lists it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub default: bool,
    #[serde(flatten)]
    pub model: Value,
}

impl ModelEntry {
    pub fn list(config: &RideConfig) -> Vec<Self> {
        let default = config.default_model().unwrap_or_default();
        config
            .providers
            .iter()
            .flat_map(|(provider, entry)| {
                entry
                    .get("models")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .map(move |(name, model)| (provider, name, model))
            })
            .map(|(provider, name, model)| Self {
                name: name.clone(),
                provider: provider.clone(),
                default: name == default,
                model: model.clone(),
            })
            .collect()
    }
}

pub(crate) fn deserialize_config(raw: &str) -> Result<RideConfig, RideError> {
    let config: RideConfig = serde_json::from_str(raw)?;
    Ok(config)
}

pub(crate) fn deserialize_patch(raw: &str) -> Result<RideConfigPatch, RideError> {
    let patch: RideConfigPatch = serde_json::from_str(raw)?;
    Ok(patch)
}

static CONFIG_HOME: RwLock<Option<PathBuf>> = RwLock::new(None);

pub(crate) fn set_config_home(home: PathBuf) {
    *CONFIG_HOME.write().unwrap_or_else(|e| e.into_inner()) = Some(home);
}

fn config_file() -> Result<PathBuf, String> {
    let home = CONFIG_HOME
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("the workspace config home is not set")?;
    Ok(PathBuf::from(crate::ride::kernel::sys::host_fs_path(
        &home.join("config.json").to_string_lossy(),
    )))
}

/// Reads `<ride_home>/config.json` over `host_fs`, seeding an empty config on
/// first boot. A corrupt config fails `init` as the swap health probe.
pub(crate) fn load_config() -> Result<RideConfig, String> {
    let path = config_file()?;
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        std::fs::write(&path, "{\n  \"providers\": {}\n}\n").map_err(|err| err.to_string())?;
    }
    let raw = std::fs::read_to_string(&path).map_err(|err| err.to_string())?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut value: Value = serde_json::from_str(stripped).map_err(|err| err.to_string())?;
    if let Some(object) = value.as_object_mut() {
        object.remove("remote_secret");
    }
    serde_json::from_value(value).map_err(|err| err.to_string())
}

/// Writes `config` back to `config.json`, preserving `remote_secret`.
pub(crate) fn save_config(config: &RideConfig) -> Result<(), String> {
    let path = config_file()?;
    let remote_secret = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| {
            let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            serde_json::from_str::<Value>(stripped).ok()
        })
        .and_then(|mut value| {
            value
                .as_object_mut()
                .and_then(|object| object.remove("remote_secret"))
        })
        .and_then(|secret| secret.as_str().map(str::to_string))
        .filter(|secret| !secret.is_empty());
    let mut value = serde_json::to_value(config).map_err(|err| err.to_string())?;
    if let (Some(object), Some(secret)) = (value.as_object_mut(), remote_secret) {
        object.insert("remote_secret".into(), Value::String(secret));
    }
    let mut body = serde_json::to_string_pretty(&value).map_err(|err| err.to_string())?;
    body.push('\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::write(&path, body).map_err(|err| err.to_string())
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
                        "small": { "effort": ["low", "xhigh"], "context_length": 128000 }
                    }
                }
            }
        }"#;
        let config: RideConfig = serde_json::from_str(raw).expect("a legacy config");
        assert_eq!(
            config.model("small").and_then(|model| model.get("effort")),
            Some(&serde_json::json!(["low", "xhigh"]))
        );
        assert_eq!(
            config
                .model("small")
                .and_then(|model| model.get("context_length")),
            Some(&serde_json::json!(128_000))
        );
        assert_eq!(config.default_model(), Some("small"));
        assert!(config.issues().is_empty());

        let written = serde_json::to_value(&config).expect("serialize");
        assert_eq!(
            written["providers"]["stub"]["apiType"],
            serde_json::json!("openai_chat_complete")
        );
    }

    #[test]
    fn a_provider_without_an_endpoint_is_an_issue() {
        let raw = r#"{"providers": {"stub": {"models": {"small": {}}}}}"#;
        let config: RideConfig = serde_json::from_str(raw).expect("a config");
        let issues = config.issues();
        assert!(
            issues
                .iter()
                .any(|issue| matches!(issue, ConfigIssue::ProviderBaseUrlEmpty { .. })),
            "the empty endpoint is named: {issues:?}"
        );
    }

    #[test]
    fn a_config_patch_persists_one_namespace_without_touching_others() {
        let mut config = RideConfig::default();
        config
            .extensions
            .insert("persona".into(), serde_json::json!({"enabled": true}));
        config.extensions.insert(
            "sources".into(),
            serde_json::json!({"bot": {"enabled": true}}),
        );

        let patch: RideConfigPatch = serde_json::from_value(serde_json::json!({
            "extensions": { "persona": {"enabled": false, "flow": "draw"} }
        }))
        .expect("a patch parses");
        patch.apply(&mut config);

        assert_eq!(
            config.extensions.get("persona"),
            Some(&serde_json::json!({"enabled": false, "flow": "draw"}))
        );
        assert!(
            config.extensions.contains_key("sources"),
            "other namespaces stay"
        );

        let delete: RideConfigPatch = serde_json::from_value(serde_json::json!({
            "extensions": { "persona": null }
        }))
        .expect("a delete parses");
        delete.apply(&mut config);
        assert!(!config.extensions.contains_key("persona"));
        let bytes = serde_json::to_vec(&config).expect("config serializes");
        let reread: RideConfig = serde_json::from_slice(&bytes).expect("config round trips");
        assert_eq!(reread.extensions, config.extensions);
    }
}
