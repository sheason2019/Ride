//! Workspace `config.json`: the provider endpoints, the models they serve, and
//! the extension-owned settings namespaces.
//!
//! The file is kept as JSON, not as a typed table. This module serves
//! `/api/config` verbatim and writes the same bytes back, so what it needs from
//! a provider is *validation* and the two lookups its gateway makes: a model's
//! context window, and the default model a new agent starts on. The typed table
//! — api types, auth styles, efforts, modalities — belongs to `ride-std-agent`,
//! which is the side that actually builds a provider request; keeping a second
//! copy here would be a copy that must not drift.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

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

    /// How many tokens `name`'s window holds, when its entry says.
    pub fn context_length(&self, name: &str) -> Option<u32> {
        let length = self.model(name)?.get("context_length")?;
        u32::try_from(length.as_u64()?).ok()
    }

    /// Everything wrong with the file, in reading order. A config with any issue
    /// is refused rather than defaulted: a misspelt endpoint would otherwise
    /// reach a model as a request nobody can serve.
    pub fn issues(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        let mut seen = std::collections::HashSet::new();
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

/// What a `PATCH /api/config` changes: the namespaces it names, and nothing
/// else. A `null` value removes its namespace.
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
        assert_eq!(config.context_length("small"), Some(128_000));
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
