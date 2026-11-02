//! Ride's `config.json`: the model providers a workspace's agents may call,
//! the models each one serves, and the workspace's media generation setting.
//! How a daemon serves the workspace is the daemon's own configuration, not
//! this file's.

use ride_ai::{Effort, ModelConfig, ProviderConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The answer budget of a model whose config names none.
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

/// How much a workspace's media flow may hold, matching a Story's own flow.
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
    #[serde(default)]
    pub mcp: McpConfig,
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
    McpCommandEmpty { server: String },
    McpUrlEmpty { server: String },
    McpUrlScheme { server: String },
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
            Self::McpCommandEmpty { server } => {
                format!("MCP server `{server}` has an empty command")
            }
            Self::McpUrlEmpty { server } => format!("MCP server `{server}` has an empty url"),
            Self::McpUrlScheme { server } => {
                format!("MCP server `{server}` needs an http or https url")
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
    pub mcp: Option<McpConfig>,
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
        if let Some(mcp) = self.mcp {
            base.mcp = mcp;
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
        issues.extend(mcp_issues(&self.mcp));
        issues
    }
}

/// The MCP servers a workspace connects to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct McpConfig {
    /// Keyed by the name the workspace gives each server; the tools are
    /// advertised under it.
    #[serde(default)]
    pub servers: BTreeMap<String, McpServer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    /// Whether the workspace connects to this server. Off keeps the entry
    /// without offering its tools.
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(flatten)]
    pub transport: McpTransport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum McpTransport {
    /// A local server the workspace starts and speaks to over its stdio.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    /// A remote server reached over the MCP Streamable HTTP transport.
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

/// An external source the workspace runs: a process fed by some input (an IM
/// bot, a feed) that speaks the inbox JSON-RPC over its stdio. It pushes
/// messages into its subscribers' inboxes and sends their replies back out.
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

impl McpConfig {
    /// Refuses entries that could never connect.
    pub fn check(&self) -> Result<(), String> {
        match mcp_issues(self).first() {
            Some(issue) => Err(issue.message()),
            None => Ok(()),
        }
    }
}

fn mcp_issues(mcp: &McpConfig) -> Vec<ConfigIssue> {
    let mut issues = Vec::new();
    for (name, server) in &mcp.servers {
        if name.trim().is_empty() {
            // An empty name is not a form the picker offers; nothing to code.
            continue;
        }
        match &server.transport {
            McpTransport::Stdio { command, .. } if command.trim().is_empty() => {
                issues.push(ConfigIssue::McpCommandEmpty {
                    server: name.clone(),
                });
            }
            McpTransport::Http { url, .. } if url.trim().is_empty() => {
                issues.push(ConfigIssue::McpUrlEmpty {
                    server: name.clone(),
                });
            }
            McpTransport::Http { url, .. }
                if !url.starts_with("http://") && !url.starts_with("https://") =>
            {
                issues.push(ConfigIssue::McpUrlScheme {
                    server: name.clone(),
                });
            }
            _ => {}
        }
    }
    issues
}

impl RideConfig {
    /// The provider serving a model, and the model, by the workspace's name for
    /// it.
    pub fn model(&self, name: &str) -> Option<(&Provider, &Model)> {
        self.providers
            .values()
            .find_map(|provider| provider.models.get(name).map(|model| (provider, model)))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_provider_carries_its_endpoint_and_models() {
        let config: RideConfig = serde_json::from_value(json!({
            "providers": {
                "p": {
                    "apiType": "anthropic_messages",
                    "base_url": "https://example.com",
                    "api_key": "k",
                    "models": {
                        "fast": {
                            "id": "fast-2",
                            "context_length": 200000,
                            "input": ["text", "image"]
                        }
                    }
                }
            }
        }))
        .unwrap();
        let (provider, model) = config.model("fast").unwrap();
        assert_eq!(provider.endpoint.base_url, "https://example.com");
        assert_eq!(model.config("fast").id, "fast-2");
        assert_eq!(model.config("fast").max_output_tokens, 8192);
        assert!(model.sees_images());
        assert!(config.model("slow").is_none());
    }

    #[test]
    fn mcp_servers_read_both_transports() {
        let config: RideConfig = serde_json::from_value(json!({
            "mcp": {
                "servers": {
                    "fs": {
                        "transport": "stdio",
                        "command": "npx",
                        "args": ["-y", "server-filesystem", "/tmp"],
                        "env": { "TOKEN": "secret" }
                    },
                    "remote": {
                        "enabled": false,
                        "transport": "http",
                        "url": "https://example.com/mcp",
                        "headers": { "Authorization": "Bearer token" }
                    }
                }
            }
        }))
        .unwrap();

        assert!(config.mcp.check().is_ok());
        let fs = &config.mcp.servers["fs"];
        assert!(fs.enabled);
        let McpTransport::Stdio { command, args, env } = &fs.transport else {
            panic!("fs is stdio");
        };
        assert_eq!(command, "npx");
        assert_eq!(args.len(), 3);
        assert_eq!(env["TOKEN"], "secret");
        assert!(!config.mcp.servers["remote"].enabled);

        let empty: RideConfig = serde_json::from_value(json!({
            "mcp": { "servers": { "broken": { "transport": "stdio", "command": "" } } }
        }))
        .unwrap();
        assert!(empty.mcp.check().is_err());
    }

    #[test]
    fn sources_read_their_command_and_target_agents() {
        let config: RideConfig = serde_json::from_value(json!({
            "sources": {
                "feishu": {
                    "subscribers": ["agent-1", "agent-2"],
                    "command": "lark-bridge",
                    "args": ["--profile", "work"],
                    "env": { "X": "y" }
                }
            }
        }))
        .unwrap();
        let feishu = &config.sources["feishu"];
        assert!(feishu.enabled);
        assert_eq!(feishu.subscribers, vec!["agent-1", "agent-2"]);
        assert_eq!(feishu.command, "lark-bridge");
        assert_eq!(feishu.args.len(), 2);
        assert_eq!(feishu.env["X"], "y");
        assert!(config.sources.get("absent").is_none());
    }

    #[test]
    fn a_model_declares_the_efforts_it_accepts() {
        let config: RideConfig = serde_json::from_value(json!({
            "providers": {
                "p": {
                    "apiType": "anthropic_messages",
                    "base_url": "https://example.com",
                    "api_key": "k",
                    "models": {
                        "glm": { "effort": ["low", "high", "max"] }
                    }
                }
            }
        }))
        .unwrap();
        let (_, model) = config.model("glm").unwrap();
        assert_eq!(model.effort, vec![Effort::Low, Effort::High, Effort::Max]);
        assert!(model.config("glm").effort.is_none());
        assert!(RideConfig::default().model("glm").is_none());
    }

    #[test]
    fn the_media_setting_defaults_off_and_reads_its_flow() {
        assert!(!RideConfig::default().media.enabled);
        assert_eq!(RideConfig::default().media.flow, None);

        let config: RideConfig = serde_json::from_value(json!({
            "media": { "enabled": true, "flow": "run make_image.sh" }
        }))
        .unwrap();
        assert!(config.media.enabled);
        assert_eq!(config.media.flow.as_deref(), Some("run make_image.sh"));
    }

    #[test]
    fn media_needs_a_flow_only_while_it_is_on() {
        let mut media = MediaConfig::default();
        assert!(media.check().is_ok());
        media.enabled = true;
        assert!(media.check().is_err());
        media.flow = Some("run make_image.sh".into());
        assert!(media.check().is_ok());
        media.flow = Some("   ".into());
        assert!(media.check().is_err());
        media.enabled = false;
        assert!(media.check().is_ok());
    }

    #[test]
    fn a_patch_keeps_the_sections_it_does_not_name() {
        let mut base: RideConfig = serde_json::from_value(json!({
            "providers": {
                "p": {
                    "apiType": "anthropic_messages",
                    "base_url": "https://example.com",
                    "api_key": "k",
                    "models": {}
                }
            },
            "sources": {
                "s": {"command": "run-source"}
            }
        }))
        .unwrap();
        let patch: RideConfigPatch = serde_json::from_value(json!({
            "media": {"enabled": true, "flow": "run make_image.sh"}
        }))
        .unwrap();
        patch.apply(&mut base);
        assert!(base.media.enabled);
        assert!(base.providers.contains_key("p"));
        assert!(base.sources.contains_key("s"));
    }
}
