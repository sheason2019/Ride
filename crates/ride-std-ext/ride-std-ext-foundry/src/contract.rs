//! Module AsyncAPI wire contract types and channel constants.
//!
//! Aligned with `module.json` (inspect bundled contract via `ride module bundle`).

pub mod channels {
    pub const AGENT_EXT_INSTRUCTION: &str = "agent/ext/instruction";
    pub const AGENT_EXT_TOOL_CATALOG: &str = "agent/ext/tool-catalog";
    pub const AGENT_EXT_TOOL_EXECUTE_SELF: &str =
        "agent/ext/tool-execute/ghcr.io/sheason2019/ride-std-ext-foundry";
    pub const KERNEL_EXT_LICENSES: &str = "kernel/ext/licenses";
    pub const KERNEL_MODULES: &str = "kernel/modules";
    pub const KERNEL_MODULES_INSTALL: &str = "kernel/modules/install";
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct InstructionRequest {
    pub agent_id: String,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub group: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct InstructionResponse {
    pub sections: Vec<InstructionSection>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct InstructionSection {
    pub content: String,
    pub id: String,
    pub priority: i32,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolCatalogRequest {
    pub agent_id: String,
    #[serde(default)]
    pub group: Option<String>,
    pub vision: bool,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolCatalogResponse {
    pub specs: Vec<ToolSpec>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolDisplayMeta {
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub label_i18n: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub location_key: Option<String>,
    #[serde(default)]
    pub running_label: Option<String>,
    #[serde(default)]
    pub running_label_i18n: Option<std::collections::BTreeMap<String, String>>,
    pub style: ToolDisplayStyle,
    #[serde(default)]
    pub summary_key: Option<String>,
    pub tail_preview: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum ToolDisplayStyle {
    #[serde(rename = "Code")]
    Code,
    #[serde(rename = "Prose")]
    Prose,
    #[serde(rename = "Path")]
    Path,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolExecuteRequest {
    pub agent_id: String,
    pub arguments_json: String,
    pub call_id: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub output_sink: Option<String>,
    pub tool_name: String,
    pub vision: bool,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolExecuteResponse {
    pub content_json: String,
    pub is_error: bool,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_turn: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolSpec {
    pub description: String,
    #[serde(default)]
    pub display: Option<ToolDisplayMeta>,
    pub input_schema_json: String,
    pub name: String,
}
