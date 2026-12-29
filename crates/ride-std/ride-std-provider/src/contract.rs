//! Module AsyncAPI wire contract types and channel constants.
//!
//! Aligned with `module.json` (inspect bundled contract via `ride module bundle`).

pub mod channels {
    pub const KERNEL_CONFIG_CHANGED: &str = "kernel/config/changed";
    pub const KERNEL_CONFIG_PROVIDERS: &str = "kernel/config/providers";
    pub const KERNEL_CONFIG_RELOAD: &str = "kernel/config/reload";
    pub const KERNEL_EXT_LICENSES: &str = "kernel/ext/licenses";
    pub const PROVIDER_CATALOG_READ: &str = "provider/catalog/read";
    pub const PROVIDER_CATALOG_RELOAD: &str = "provider/catalog/reload";
    pub const PROVIDER_CONFIG_RPC: &str = "provider/config/rpc";
    pub const PROVIDER_LLM_STREAM: &str = "provider/llm/stream";
    pub const PROVIDER_MODELS_LIVE: &str = "provider/models/live";
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum ApiType {
    #[serde(rename = "OpenaiChatComplete")]
    OpenaiChatComplete,
    #[serde(rename = "OpenaiResponses")]
    OpenaiResponses,
    #[serde(rename = "AnthropicMessages")]
    AnthropicMessages,
}
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize,
)]
pub enum AuthStyle {
    #[default]
    #[serde(rename = "XApiKey")]
    XApiKey,
    #[serde(rename = "Bearer")]
    Bearer,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Base64Image {
    pub data: String,
    pub media_type: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct CatalogResponse {
    pub models: Vec<PublicModel>,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum Effort {
    #[serde(rename = "Low")]
    Low,
    #[serde(rename = "Medium")]
    Medium,
    #[serde(rename = "High")]
    High,
    #[serde(rename = "Xhigh")]
    Xhigh,
    #[serde(rename = "Max")]
    Max,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum FinishReason {
    #[serde(rename = "Stop")]
    Stop,
    #[serde(rename = "ToolCalls")]
    ToolCalls,
    #[serde(rename = "Length")]
    Length,
    #[serde(rename = "Other")]
    Other(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ImageSource {
    #[serde(rename = "Url")]
    Url(String),
    #[serde(rename = "Base64")]
    Base64(Base64Image),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct IntegrationDescriptor {
    pub id: String,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ModelConfig {
    #[serde(default)]
    pub effort: Option<Effort>,
    pub id: String,
    pub max_output_tokens: u32,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Prompt {
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub extra_json: Option<String>,
    pub role: Role,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum PromptDelta {
    #[serde(rename = "Text")]
    Text(String),
    #[serde(rename = "Thinking")]
    Thinking(Thinking),
    #[serde(rename = "ToolCallStart")]
    ToolCallStart(ToolCallStart),
    #[serde(rename = "ToolCallStop")]
    ToolCallStop(ToolCall),
    #[serde(rename = "Usage")]
    Usage(Usage),
    #[serde(rename = "Finish")]
    Finish(FinishReason),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProviderConfig {
    pub api_key: String,
    pub api_type: ApiType,
    pub auth_style: AuthStyle,
    pub base_url: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProviderInput {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_type: Option<String>,
    #[serde(default)]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    pub clear_api_key: bool,
    #[serde(default)]
    pub integration: Option<String>,
    pub models: std::collections::BTreeMap<String, ProviderModelSpec>,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProviderModelSpec {
    #[serde(default)]
    pub context_length: Option<u32>,
    pub effort: Vec<String>,
    #[serde(default)]
    pub id: Option<String>,
    pub input: Vec<String>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProviderStreamRequest {
    pub disable_tools: bool,
    #[serde(default)]
    pub effort: Option<Effort>,
    pub model: String,
    pub prompts: Vec<Prompt>,
    pub session_id: String,
    pub tools: Vec<ToolSpec>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProviderView {
    pub api_key_configured: bool,
    #[serde(default)]
    pub api_key_hint: Option<String>,
    #[serde(default)]
    pub api_type: Option<String>,
    #[serde(default)]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub integration: Option<String>,
    pub models: std::collections::BTreeMap<String, ProviderModelSpec>,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProvidersApplyResponse {
    pub issues: Vec<String>,
    pub ok: bool,
    pub providers: Vec<ProviderView>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ProvidersRequest {
    #[serde(rename = "Get")]
    Get,
    #[serde(rename = "Validate")]
    Validate(Vec<ProviderInput>),
    #[serde(rename = "Save")]
    Save(Vec<ProviderInput>),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ProvidersResponse {
    pub integrations: Vec<IntegrationDescriptor>,
    pub providers: Vec<ProviderView>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PublicModel {
    #[serde(default)]
    pub compact_effort: Option<Effort>,
    #[serde(default)]
    pub context_length: Option<u32>,
    pub efforts: Vec<Effort>,
    pub id: String,
    pub max_output_tokens: u32,
    pub name: String,
    pub provider: String,
    pub vision: bool,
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
pub struct ToolCallStart {
    pub id: String,
    pub name: String,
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde :: Serialize, serde :: Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub cache_read_tokens: Option<u32>,
    #[serde(default)]
    pub cache_write_tokens: Option<u32>,
    #[serde(default)]
    pub input_tokens: Option<u32>,
    #[serde(default)]
    pub output_tokens: Option<u32>,
}
