//! Module AsyncAPI wire contract types and channel constants.
//!
//! Aligned with `module.json` (inspect bundled contract via `ride module bundle`).

pub mod channels {
    pub const AGENT_EXT_COMPACTION_FACTS: &str = "agent/ext/compaction-facts";
    pub const AGENT_EXT_INSTRUCTION: &str = "agent/ext/instruction";
    pub const AGENT_EXT_TOOL_CATALOG: &str = "agent/ext/tool-catalog";
    pub const AGENT_EXT_TOOL_EXECUTE_SELF: &str =
        "agent/ext/tool-execute/ghcr.io/sheason2019/ride-std-ext-dispatch";
    pub const AGENT_EXT_TOOL_OUTPUT: &str = "agent/ext/tool-output";
    pub const DISPATCH_MACHINES_IDENTITY: &str = "dispatch/machines/identity";
    pub const DISPATCH_MACHINES_ONLINE: &str = "dispatch/machines/online";
    pub const DISPATCH_REMOTE_EXECUTE: &str = "dispatch/remote/execute";
    pub const KERNEL_EXT_LICENSES: &str = "kernel/ext/licenses";
    pub const PEER_EXT_CHANGED: &str = "peer/ext/changed";
    pub const PEER_EXT_CHROME: &str = "peer/ext/chrome";
    pub const PEER_EXT_DECORATE_ROW: &str = "peer/ext/decorate-row";
    pub const PEER_EXT_PASTE: &str = "peer/ext/paste";
    pub const PEER_EXT_PROMPT_INGEST: &str = "peer/ext/prompt-ingest";
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Base64Image {
    pub data: String,
    pub media_type: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct CompactionFactsRequest {
    pub agent_id: String,
    pub entries: Vec<Prompt>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct CompactionFactsResponse {
    pub facts: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ContentBlock {
    #[serde(rename = "Text")]
    Text(String),
    #[serde(rename = "Image")]
    Image(ImageSource),
    #[serde(rename = "Thinking")]
    Thinking(Thinking),
    #[serde(rename = "ToolCall")]
    ToolCall(ToolCall),
    #[serde(rename = "ToolResult")]
    ToolResult(ToolResult),
    #[serde(rename = "Info")]
    Info(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ImageSource {
    #[serde(rename = "Url")]
    Url(String),
    #[serde(rename = "Base64")]
    Base64(Base64Image),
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
pub struct Prompt {
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub extra_json: Option<String>,
    pub role: Role,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PromptIngestRequest {
    pub agent_id: String,
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub extra_json: Option<String>,
    pub notification: bool,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PromptIngestResponse {
    pub content: Vec<ContentBlock>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum Role {
    #[serde(rename = "System")]
    System,
    #[serde(rename = "User")]
    User,
    #[serde(rename = "Assistant")]
    Assistant,
    #[serde(rename = "ToolResult")]
    ToolResult,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Thinking {
    #[serde(default)]
    pub signature: Option<String>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolCall {
    #[serde(default)]
    pub display: Option<ToolDisplayMeta>,
    pub id: String,
    pub input_json: String,
    pub name: String,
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
pub enum ToolOutputDelta {
    #[serde(rename = "Stdout")]
    Stdout(String),
    #[serde(rename = "Stderr")]
    Stderr(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolOutputEvent {
    pub agent_id: String,
    pub call_id: String,
    pub delta: ToolOutputDelta,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolResult {
    pub content: Vec<ToolResultBlock>,
    pub is_error: bool,
    pub name: String,
    pub tool_use_id: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ToolResultBlock {
    #[serde(rename = "Text")]
    Text(String),
    #[serde(rename = "Image")]
    Image(ImageSource),
    #[serde(rename = "Info")]
    Info(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolSpec {
    pub description: String,
    #[serde(default)]
    pub display: Option<ToolDisplayMeta>,
    pub input_schema_json: String,
    pub name: String,
}
