//! DTOs for `ride-std-workspace` provider/model config & active agent model switching.

use std::collections::BTreeMap;

use serde::Deserialize;

pub const WORKSPACE_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/workspace";
pub const CLIENT_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/client";
pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";
pub const TOPIC_PENDING_MODEL: &str = "ride-std.pending-model";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ModelRecord {
    pub name: String,
    pub provider: String,
    pub default: bool,
    pub id: Option<String>,
    pub context_length: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub effort: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProviderSummary {
    #[serde(rename = "apiType")]
    pub api_type: String,
    pub base_url: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ConfigView {
    pub providers: BTreeMap<String, ProviderSummary>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WorkspaceMeta {
    pub efforts: Vec<String>,
    pub api_types: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ActiveAgentModel {
    pub name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}
