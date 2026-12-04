//! The provider table an agent resolves its model against: `config.json`'s
//! `providers`, as the workspace hands them over on `SetProviders`.
//!
//! The file itself belongs to the workspace — it owns `config.json`, its
//! validation and its reload — so nothing here reads or writes it. What is read
//! here is the little a turn needs from one entry: the endpoint it streams from,
//! the model's id and window, the effort that model accepts, and whether it
//! sees images.
//!
//! The table is kept as JSON, not as a second typed copy of the config's
//! records. The workspace's config and the client's protocol each own their own
//! spelling of a provider; a third one here would be a third thing to keep in
//! step, for four fields that a lookup reads in one pass.

use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
use crate::store::StoreError;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

/// What agents run on, as last pushed: the provider table, replaced whole when
/// the workspace says its `config.json` changed. A turn in flight keeps what it
/// started on.
pub struct Settings {
    providers: RwLock<Arc<Providers>>,
}

impl Settings {
    pub fn new(providers: Providers) -> Self {
        Self {
            providers: RwLock::new(Arc::new(providers)),
        }
    }

    pub fn reload(&self, providers: Providers) {
        *self.providers.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(providers);
    }

    pub fn providers(&self) -> Arc<Providers> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Refuses a model the table does not have.
    pub fn check_model(&self, model: Option<&str>) -> Result<(), StoreError> {
        match model {
            Some(model) if self.providers().resolve(model).is_none() => {
                Err(StoreError::UnknownModel {
                    model: model.to_string(),
                })
            }
            _ => Ok(()),
        }
    }

    /// The effort `effort` names, if the model `model` declares it. None is
    /// the model's own default and always allowed.
    pub fn check_effort(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Option<Effort>, StoreError> {
        let Some(effort) = effort else {
            return Ok(None);
        };
        let effort = effort_from_name(effort).ok_or_else(|| StoreError::Usage {
            usage: format!("unknown effort `{effort}`; use low, medium, high, xhigh, or max"),
        })?;
        let providers = self.providers();
        let accepted = model
            .and_then(|name| providers.resolve(name))
            .map(|resolved| resolved.efforts)
            .unwrap_or_default();
        if accepted.is_empty() {
            return Err(StoreError::Usage {
                usage: format!(
                    "model `{}` has no thinking effort to set",
                    model.unwrap_or("none")
                ),
            });
        }
        if !accepted.contains(&effort) {
            let accepted = accepted
                .iter()
                .map(|effort| effort_name(*effort))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(StoreError::Usage {
                usage: format!(
                    "model `{}` accepts effort {accepted}, not `{}`",
                    model.unwrap_or("none"),
                    effort_name(effort)
                ),
            });
        }
        Ok(Some(effort))
    }
}

const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

/// The providers a turn resolves against, as the config files them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Providers {
    held: BTreeMap<String, Value>,
}

impl Providers {
    /// Reads a `SetProviders` frame's `providers` object. An entry whose endpoint
    /// names an api type or auth header this build does not speak is refused
    /// here, once, rather than reaching a model as a request nobody can serve.
    pub fn read(providers: Value) -> Result<Self, String> {
        let held: BTreeMap<String, Value> = serde_json::from_value(providers)
            .map_err(|err| format!("the providers did not read: {err}"))?;
        for (name, provider) in &held {
            endpoint(provider).map_err(|err| format!("provider `{name}`: {err}"))?;
        }
        Ok(Self { held })
    }

    /// The first model any provider offers: what an agent created without a
    /// model runs on.
    pub fn default_model(&self) -> Option<&str> {
        self.held
            .values()
            .flat_map(models)
            .map(|(name, _)| name)
            .next()
    }

    /// The model `name` names, and the provider that serves it.
    pub fn model(&self, name: &str) -> Option<(&str, &Value)> {
        self.held.iter().find_map(|(provider_name, provider)| {
            models(provider)
                .find(|(held, _)| *held == name)
                .map(|(_, model)| (provider_name.as_str(), model))
        })
    }

    /// What a turn on `name` runs with: the endpoint it streams from, the model
    /// config a request carries, and whether that model reads images.
    pub fn resolve(&self, name: &str) -> Option<Resolved> {
        let (provider_name, model) = self.model(name)?;
        let provider = self.held.get(provider_name)?;
        Some(Resolved {
            endpoint: endpoint(provider).ok()?,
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
            efforts: efforts(model),
            sees_images: sees_images(model),
        })
    }
}

/// One model, resolved against the provider that serves it.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub endpoint: ProviderConfig,
    pub id: String,
    pub max_output_tokens: u32,
    pub context_length: Option<u32>,
    pub efforts: Vec<Effort>,
    pub sees_images: bool,
}

impl Resolved {
    /// The model config a request carries. The effort is set by the caller: it
    /// is the turn's choice, filtered against what this model accepts.
    pub fn config(&self) -> ModelConfig {
        ModelConfig {
            id: self.id.clone(),
            max_output_tokens: self.max_output_tokens,
            effort: None,
        }
    }

    /// The effort `name` asks for, when this model accepts it.
    pub fn effort(&self, name: &str) -> Option<Effort> {
        let effort = effort_from_name(name)?;
        self.efforts.contains(&effort).then_some(effort)
    }
}

/// Every model a provider entry declares, by name.
fn models(provider: &Value) -> impl Iterator<Item = (&str, &Value)> {
    provider
        .get("models")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, model)| (name.as_str(), model))
}

/// One provider's endpoint, in the shape a request carries.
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

/// The efforts a model declares, by name. A name this build does not speak is
/// dropped rather than refused: the config's own validation is the side that
/// says what a config may hold.
fn efforts(model: &Value) -> Vec<Effort> {
    model
        .get("effort")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(effort_from_name)
        .collect()
}

/// The word an effort is stored as. One table for both directions: a name a
/// config holds and a name a row carries are the same five words.
pub fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
    }
}

/// The effort a stored word names, or none when it names no effort this build
/// speaks.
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

fn sees_images(model: &Value) -> bool {
    model
        .get("input")
        .and_then(Value::as_array)
        .is_some_and(|inputs| inputs.iter().any(|input| input == "image"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn table() -> Providers {
        Providers::read(json!({
            "stub": {
                "apiType": "openai_chat_complete",
                "base_url": "http://localhost:1234",
                "api_key": "stub",
                "models": {
                    "small": { "effort": ["low", "xhigh"], "context_length": 128000 },
                    "seeing": { "input": ["text", "image"] }
                }
            }
        }))
        .expect("a provider table")
    }

    #[test]
    fn a_model_resolves_to_its_endpoint_and_window() {
        let providers = table();
        let resolved = providers.resolve("small").expect("the model resolves");
        assert_eq!(resolved.endpoint.base_url, "http://localhost:1234");
        assert_eq!(resolved.effort("xhigh"), Some(Effort::Xhigh));
        assert_eq!(
            resolved.effort("max"),
            None,
            "this model does not accept max"
        );
        assert_eq!(resolved.context_length, Some(128_000));
        assert!(!resolved.sees_images);
        // The table is held as JSON object keys, so "the first model" is the
        // lowest name rather than the first one written: `seeing` sorts before
        // `small`. A create without a model still gets one the table offers.
        assert_eq!(providers.default_model(), Some("seeing"));
    }

    #[test]
    fn a_model_that_reads_images_says_so() {
        let providers = table();
        let resolved = providers.resolve("seeing").expect("the model resolves");
        assert!(resolved.sees_images);
        assert!(resolved.efforts.is_empty(), "it declares no effort");
    }

    #[test]
    fn an_endpoint_with_an_unknown_api_type_is_refused() {
        let refused = Providers::read(json!({
            "stub": { "apiType": "anthropic", "base_url": "x", "api_key": "k", "models": {} }
        }));
        let error = refused.expect_err("an unknown api type is refused");
        assert!(error.contains("unknown apiType"), "{error}");
    }
}
