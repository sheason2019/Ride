//! Channel addresses and minimal wire types aligned with `module.json` and `ride-std-agent`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod channels {
    pub const TAURI_EXT_ENTRIES: &str = "tauri/ext/entries";
    pub const CHAT_EXT_MINIAPPS: &str = "chat/ext/miniapps";
    pub const AGENT_EXT_INSTRUCTION: &str = "agent/ext/instruction";
    pub const AGENT_EXT_TOOL_CATALOG: &str = "agent/ext/tool-catalog";
    pub const AGENT_EXT_TOOL_EXECUTE_SELF: &str =
        "agent/ext/tool-execute/ghcr.io/sheason2019/ride-std-ext-avatar";
    pub const AVATAR_RPC: &str = "avatar/rpc";
    pub const AVATAR_STREAM: &str = "avatar/stream";
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstructionRequest {
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstructionSection {
    pub content: String,
    pub id: String,
    pub priority: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstructionResponse {
    pub sections: Vec<InstructionSection>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolCatalogRequest {
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub enum ToolDisplayStyle {
    Prose,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolDisplayMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_i18n: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_label_i18n: Option<BTreeMap<String, String>>,
    pub style: ToolDisplayStyle,
    pub tail_preview: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<ToolDisplayMeta>,
    pub input_schema_json: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolCatalogResponse {
    pub specs: Vec<ToolSpec>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolExecuteRequest {
    pub tool_name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolExecuteResponse {
    pub content_json: String,
    pub is_error: bool,
}
