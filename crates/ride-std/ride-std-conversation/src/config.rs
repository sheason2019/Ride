//! Ride's `config.json`: the model providers a workspace's agents may call,
//! the models each one serves, and the workspace's media generation setting.
//! How a daemon serves the workspace is the daemon's own configuration, not
//! this file's.

use ride_std_core::types::{Effort, ModelConfig, ProviderConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The answer budget of a model whose config names none.
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

/// How much a workspace's media flow may hold.
const MAX_MEDIA_FLOW: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RideConfig {
    /// Keyed by the name the config gives each provider.
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    /// The workspace's media generation capability, shared by its agents.
    #[serde(default)]
    pub media: MediaConfig,
    /// External Model Context Protocol servers whose tools the workspace's
    /// top-level agents may call.
    /// External sources the workspace runs, each feeding one agent's inbox and
    /// sending that agent's replies back, over JSON-RPC on its stdio.
    #[serde(default)]
    pub sources: BTreeMap<String, SourceConfig>,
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
    MediaFlowRequired,
    MediaFlowTooLong { max: usize },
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
            Self::MediaFlowRequired => "media generation is on but has no flow".into(),
            Self::MediaFlowTooLong { max } => {
                format!("a media flow is at most {max} characters")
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
    #[serde(default)]
    pub media: Option<MediaConfig>,
    #[serde(default)]
    pub sources: Option<BTreeMap<String, SourceConfig>>,
}

impl RideConfigPatch {
    /// Writes what the patch names over `base`, leaving the rest as it was.
    pub fn apply(self, base: &mut RideConfig) {
        if let Some(providers) = self.providers {
            base.providers = providers;
        }
        if let Some(media) = self.media {
            base.media = media;
        }
        if let Some(sources) = self.sources {
            base.sources = sources;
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
        issues.extend(media_issues(&self.media));
        issues
    }
}

/// An external source the workspace runs: a process fed by some input (an IM
/// bot, a feed) that speaks the inbox JSON-RPC over its stdio. It pushes
/// messages into its subscribers' inboxes; when a subscriber finishes the
/// turn that took a message in, its answer is written back as `inbox/reply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceConfig {
    /// Whether the workspace runs this source. Off keeps the entry idle.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The agents every inbound message is delivered to. An IM bot that answers
    /// should name one, so the conversation is not answered twice.
    #[serde(default)]
    pub subscribers: Vec<String>,
    /// What to tell the agent about this source when a message from it arrives:
    /// how to reply, and any caveats. Carried in that message's info line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tips: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

/// The media generation a workspace offers its agents: whether it is on, and
/// the flow an agent follows to make media.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaConfig {
    /// Whether agents may generate media in this workspace.
    #[serde(default)]
    pub enabled: bool,
    /// The steps an agent follows, written and tested by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
}

impl MediaConfig {
    /// Refuses to turn media on without a flow, or to hold an over-long one.
    pub fn check(&self) -> Result<(), String> {
        match media_issues(self).first() {
            Some(issue) => Err(issue.message()),
            None => Ok(()),
        }
    }
}

fn media_issues(media: &MediaConfig) -> Vec<ConfigIssue> {
    let flow = media.flow.as_deref().map(str::trim).unwrap_or("");
    let mut issues = Vec::new();
    if media.enabled && flow.is_empty() {
        issues.push(ConfigIssue::MediaFlowRequired);
    }
    if flow.chars().count() > MAX_MEDIA_FLOW {
        issues.push(ConfigIssue::MediaFlowTooLong {
            max: MAX_MEDIA_FLOW,
        });
    }
    issues
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    #[serde(flatten)]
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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
