//! Client-side config shapes: validation for settings forms and settings
//! export/import envelopes exchanged over `ride:std-workspace/rpc`.

use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ProviderConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfig {
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    #[serde(default)]
    pub extensions: BTreeMap<String, Value>,
}

impl RideConfig {
    pub fn issue_messages(&self) -> Vec<String> {
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for (provider_name, provider) in &self.providers {
            if provider_name.trim().is_empty() {
                issues.push("a provider needs a name".into());
            }
            if provider.endpoint.base_url.trim().is_empty() {
                issues.push(format!("provider `{provider_name}` has an empty base_url"));
            }
            for model_name in provider.models.keys() {
                if model_name.trim().is_empty() {
                    issues.push(format!(
                        "a model of provider `{provider_name}` needs a name"
                    ));
                }
                if !seen.insert(model_name.as_str()) {
                    issues.push(format!(
                        "duplicate model name `{model_name}` across providers"
                    ));
                }
            }
        }
        issues
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfigPatch {
    #[serde(default)]
    pub providers: Option<BTreeMap<String, Provider>>,
    #[serde(default)]
    pub extensions: Option<BTreeMap<String, Value>>,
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
struct ProviderWire {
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

impl TryFrom<ProviderWire> for Provider {
    type Error = String;

    fn try_from(wire: ProviderWire) -> Result<Self, Self::Error> {
        let api_type = match wire.api_type.as_str() {
            "openai_chat_complete" => ApiType::OpenaiChatComplete,
            "openai_responses" => ApiType::OpenaiResponses,
            "anthropic_messages" => ApiType::AnthropicMessages,
            other => return Err(format!("unknown apiType `{other}`")),
        };
        let auth_style = match wire.auth_header.as_deref() {
            None | Some("x_api_key") => AuthStyle::XApiKey,
            Some("bearer") => AuthStyle::Bearer,
            Some(other) => return Err(format!("unknown authHeader `{other}`")),
        };
        Ok(Self {
            endpoint: ProviderConfig {
                api_type,
                base_url: wire.base_url,
                api_key: wire.api_key,
                auth_style,
            },
            models: wire.models,
        })
    }
}

impl From<Provider> for ProviderWire {
    fn from(provider: Provider) -> Self {
        let auth_header = match provider.endpoint.auth_style {
            AuthStyle::XApiKey => None,
            AuthStyle::Bearer => Some("bearer".into()),
        };
        Self {
            api_type: provider.endpoint.api_type.name().into(),
            base_url: provider.endpoint.base_url,
            api_key: provider.endpoint.api_key,
            auth_header,
            models: provider.models,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ProviderWire", into = "ProviderWire")]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
