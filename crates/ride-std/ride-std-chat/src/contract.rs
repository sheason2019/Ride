//! Module AsyncAPI wire contract types and channel constants.
//!
//! Aligned with `module.json` (inspect bundled contract via `ride module bundle`).

pub mod channels {
    pub const AGENT_EXT_CONFIG_SCHEMA: &str = "agent/ext/config-schema";
    pub const CHAT_CONFIG_RPC: &str = "chat/config/rpc";
    pub const CHAT_CONFIG_SCHEMA: &str = "chat/config/schema";
    pub const CHAT_EXT_MINIAPPS: &str = "chat/ext/miniapps";
    pub const KERNEL_CONFIG_RELOAD: &str = "kernel/config/reload";
    pub const KERNEL_EXT_LICENSES: &str = "kernel/ext/licenses";
    pub const KERNEL_STATE_CHANGED: &str = "kernel/state/changed";
    pub const KERNEL_STATE_READ: &str = "kernel/state/read";
    pub const KERNEL_STATE_WRITE_ACTIVE_AGENT: &str = "kernel/state/write/ride-std.active-agent";
    pub const PEER_EXT_PASTE: &str = "peer/ext/paste";
    pub const PEER_MEDIA_READ: &str = "peer/media/read";
    pub const PEER_SESSION_CONTROL: &str = "peer/session/control";
    pub const PEER_SESSION_READ: &str = "peer/session/read";
    pub const PEER_SESSION_STREAM: &str = "peer/session/stream";
    pub const PROVIDER_CONFIG_RPC: &str = "provider/config/rpc";
    pub const TAURI_EXT_ENTRIES: &str = "tauri/ext/entries";
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum AgentState {
    #[serde(rename = "Idle")]
    Idle,
    #[serde(rename = "Answering")]
    Answering,
    #[serde(rename = "Compacting")]
    Compacting,
    #[serde(rename = "Interrupted")]
    Interrupted,
    #[serde(rename = "Failed")]
    Failed(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AgentView {
    #[serde(default)]
    pub avatar: Option<String>,
    pub badges: Vec<SlotBadge>,
    pub busy: bool,
    #[serde(default)]
    pub context_label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub failed: Option<String>,
    pub id: String,
    pub interrupted: bool,
    #[serde(default)]
    pub model: Option<String>,
    pub name: String,
    pub state: AgentState,
    pub state_label: String,
    pub status_label: String,
    pub usage: TokenMeter,
    pub usage_parts: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum BadgeTone {
    #[serde(rename = "Muted")]
    Muted,
    #[serde(rename = "Accent")]
    Accent,
    #[serde(rename = "Success")]
    Success,
    #[serde(rename = "Warning")]
    Warning,
    #[serde(rename = "Error")]
    Error,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ChatPart {
    #[serde(rename = "Content")]
    Content(ContentPart),
    #[serde(rename = "Thinking")]
    Thinking(ThinkingPart),
    #[serde(rename = "Tool")]
    Tool(ToolPart),
    #[serde(rename = "Folded")]
    Folded(FoldedPart),
    #[serde(rename = "Video")]
    Video(VideoPart),
    #[serde(rename = "File")]
    File(FilePart),
    #[serde(rename = "Notice")]
    Notice(NoticePart),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ChromeSlotItem {
    pub slot: String,
    pub text: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum CommandAction {
    #[serde(rename = "Help")]
    Help,
    #[serde(rename = "Reload")]
    Reload,
    #[serde(rename = "Exit")]
    Exit,
    #[serde(rename = "Config")]
    Config,
    #[serde(rename = "Modules")]
    Modules,
    #[serde(rename = "NewAgent")]
    NewAgent,
    #[serde(rename = "Models")]
    Models,
    #[serde(rename = "Agent")]
    Agent,
    #[serde(rename = "Extension")]
    Extension,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum CommandScope {
    #[serde(rename = "Local")]
    Local,
    #[serde(rename = "Agent")]
    Agent,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ContentPart {
    pub image_sizes: Vec<ImageDimension>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ConversationMove {
    #[serde(rename = "Whole")]
    Whole,
    #[serde(rename = "Rows")]
    Rows(RowsMove),
    #[serde(rename = "Live")]
    Live,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct FilePart {
    pub name: String,
    #[serde(default)]
    pub size: Option<u64>,
    pub url: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct FoldedPart {
    pub badges: Vec<SlotBadge>,
    pub header: String,
    pub header_i18n: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub summary: Option<String>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ImageAttachment {
    #[serde(default)]
    pub height: Option<u32>,
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ImageDimension {
    pub height: u32,
    pub path: String,
    pub width: u32,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct IntegrationDescriptor {
    pub id: String,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct LiveState {
    pub busy: bool,
    pub inbox: Vec<MessageDraft>,
    pub row_count: u64,
    pub started: bool,
    #[serde(default)]
    pub state_label: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct MessageDraft {
    pub display_text: String,
    #[serde(default)]
    pub id: Option<String>,
    pub media: Vec<String>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ModelView {
    #[serde(default)]
    pub context_label: Option<String>,
    #[serde(default)]
    pub context_length: Option<u32>,
    pub effort: Vec<String>,
    #[serde(default)]
    pub id: Option<String>,
    pub input: Vec<String>,
    pub max_output_tokens: u32,
    pub name: String,
    pub provider: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum NoticePart {
    #[serde(rename = "Interrupted")]
    Interrupted,
    #[serde(rename = "Failed")]
    Failed(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PanelKeyBinding {
    pub action: String,
    pub blur: bool,
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PanelSlotRow {
    pub active: bool,
    pub badges: Vec<SlotBadge>,
    pub bindings: Vec<PanelKeyBinding>,
    pub id: String,
    pub label: String,
    pub spinner: bool,
    pub status_text: String,
    pub tone: BadgeTone,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PeerSnapshot {
    pub agents: Vec<AgentView>,
    pub chrome_slots: Vec<ChromeSlotItem>,
    pub commands: Vec<SlashCommand>,
    pub live_state: LiveState,
    pub models: Vec<ModelView>,
    pub panel_rows: Vec<PanelSlotRow>,
    #[serde(default)]
    pub selected: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum PromptRole {
    #[serde(rename = "User")]
    User,
    #[serde(rename = "Assistant")]
    Assistant,
    #[serde(rename = "Compaction")]
    Compaction,
    #[serde(rename = "Notice")]
    Notice,
    #[serde(rename = "Other")]
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum PromptStatus {
    #[serde(rename = "Streaming")]
    Streaming,
    #[serde(rename = "Complete")]
    Complete,
    #[serde(rename = "Interrupted")]
    Interrupted,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PromptView {
    pub badges: Vec<SlotBadge>,
    pub id: String,
    pub images: Vec<ImageAttachment>,
    pub parts: Vec<ChatPart>,
    pub role: PromptRole,
    pub status: PromptStatus,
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
pub struct RowsMove {
    pub changed: Vec<u64>,
    #[serde(default)]
    pub listing: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct SlashAnswer {
    pub action: CommandAction,
    pub args: String,
    pub line: String,
    pub name: String,
    #[serde(default)]
    pub scope: Option<CommandScope>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct SlashCommand {
    pub action: CommandAction,
    pub description: String,
    pub name: String,
    pub scope: CommandScope,
    pub usage: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct SlotBadge {
    #[serde(default)]
    pub live_since_ms: Option<i64>,
    #[serde(default)]
    pub text: Option<String>,
    pub tone: BadgeTone,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ThinkingPart {
    pub badges: Vec<SlotBadge>,
    pub ended: bool,
    pub text: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde :: Serialize, serde :: Deserialize)]
pub struct TokenMeter {
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub context_tokens: u64,
    #[serde(default)]
    pub context_window: Option<u32>,
    pub input_tokens: u64,
    pub output_tokens: u64,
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
pub struct ToolPart {
    #[serde(default)]
    pub arguments: Option<String>,
    pub badges: Vec<SlotBadge>,
    pub call_id: String,
    pub display_style: ToolDisplayStyle,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    pub label_i18n: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub location: Option<String>,
    pub media: Vec<String>,
    pub name: String,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub running_label: Option<String>,
    pub running_label_i18n: std::collections::BTreeMap<String, String>,
    pub sections: Vec<ToolSection>,
    pub status: ToolStatus,
    #[serde(default)]
    pub summary: Option<String>,
    pub tail_preview: bool,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolSection {
    pub label: String,
    pub text: String,
    pub tone: BadgeTone,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum ToolStatus {
    #[serde(rename = "Running")]
    Running,
    #[serde(rename = "Succeeded")]
    Succeeded,
    #[serde(rename = "Failed")]
    Failed,
    #[serde(rename = "TimedOut")]
    TimedOut,
    #[serde(rename = "Unfinished")]
    Unfinished,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct VideoPart {
    pub alt: String,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub size: Option<u64>,
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
}
