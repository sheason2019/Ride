//! Module AsyncAPI wire contract types and channel constants.
//!
//! Aligned with `module.json` (inspect bundled contract via `ride module bundle`).

pub mod channels {
    pub const AGENT_EVENTS_BUS: &str = "agent/events/bus";
    pub const AGENT_EXT_ASSISTANT_ANNOTATE: &str = "agent/ext/assistant-annotate";
    pub const AGENT_EXT_INSTRUCTION: &str = "agent/ext/instruction";
    pub const AGENT_EXT_PROMPT_INGEST: &str = "agent/ext/prompt-ingest";
    pub const AGENT_EXT_TOOL_ANNOTATE: &str = "agent/ext/tool-annotate";
    pub const KERNEL_EXT_LICENSES: &str = "kernel/ext/licenses";
    pub const PEER_EXT_CHANGED: &str = "peer/ext/changed";
    pub const PEER_EXT_DECORATE_AGENTS: &str = "peer/ext/decorate-agents";
    pub const PEER_EXT_DECORATE_ROW: &str = "peer/ext/decorate-row";
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum AgentEvent {
    #[serde(rename = "UserPrompt")]
    UserPrompt(UserPromptEvent),
    #[serde(rename = "AssistantStarted")]
    AssistantStarted(AssistantStartedEvent),
    #[serde(rename = "DraftDelta")]
    DraftDelta(DraftDeltaEvent),
    #[serde(rename = "ThinkingMarked")]
    ThinkingMarked(ThinkingMarkedEvent),
    #[serde(rename = "AssistantFinished")]
    AssistantFinished(AssistantFinishedEvent),
    #[serde(rename = "ToolStarted")]
    ToolStarted(ToolStartedEvent),
    #[serde(rename = "ToolOutput")]
    ToolOutput(ToolOutputEvent),
    #[serde(rename = "ToolFinished")]
    ToolFinished(ToolFinishedEvent),
    #[serde(rename = "Compacted")]
    Compacted(CompactedEvent),
    #[serde(rename = "NoticeAppended")]
    NoticeAppended(NoticeAppendedEvent),
    #[serde(rename = "RecordCut")]
    RecordCut(RecordCutEvent),
    #[serde(rename = "OwedToolResults")]
    OwedToolResults(OwedToolResultsEvent),
    #[serde(rename = "RecoveryPrompted")]
    RecoveryPrompted(RecoveryPromptEvent),
    #[serde(rename = "StatusChanged")]
    StatusChanged(StatusChangedEvent),
    #[serde(rename = "InboxQueued")]
    InboxQueued(InboxQueuedEvent),
    #[serde(rename = "InboxRemoved")]
    InboxRemoved(InboxRemovedEvent),
    #[serde(rename = "AgentCreated")]
    AgentCreated(String),
    #[serde(rename = "AgentDeleted")]
    AgentDeleted(String),
    #[serde(rename = "TurnDetached")]
    TurnDetached(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AgentMeta {
    #[serde(default)]
    pub avatar: Option<String>,
    pub cached_spent: Spent,
    pub created_at: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub extra_json: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    pub id: String,
    #[serde(default)]
    pub last_active_at: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AgentView {
    #[serde(default)]
    pub context: Option<Usage>,
    pub is_open: bool,
    pub meta: AgentMeta,
    pub seen_at: String,
    pub spent: Spent,
    pub status: Status,
    #[serde(default)]
    pub window: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AssistantAnnotateRequest {
    pub agent_id: String,
    pub turn_id: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AssistantAnnotateResponse {
    #[serde(default)]
    pub extra_json: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AssistantFinishedEvent {
    pub agent_id: String,
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub extra_json: Option<String>,
    pub id: String,
    #[serde(default)]
    pub usage: Option<Usage>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct AssistantStartedEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Base64Image {
    pub data: String,
    pub media_type: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct CompactedEvent {
    pub agent_id: String,
    pub content: Vec<ContentBlock>,
    pub created_at: String,
    pub id: String,
    #[serde(default)]
    pub kept_from: Option<String>,
    #[serde(default)]
    pub usage: Option<Usage>,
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
pub struct DraftDeltaEvent {
    pub agent_id: String,
    pub delta: PromptDelta,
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
pub struct InboxEntry {
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub extra_json: Option<String>,
    pub id: String,
    pub notification: bool,
    pub role: Role,
    pub sent_at: String,
    #[serde(default)]
    pub taken: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct InboxQueuedEvent {
    pub agent_id: String,
    pub entry: InboxEntry,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct InboxRemovedEvent {
    pub agent_id: String,
    pub id: String,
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
pub struct NoticeAppendedEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub message: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct OwedToolResultsEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
    pub results: Vec<ToolResult>,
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct RecordCutEvent {
    pub agent_id: String,
    #[serde(default)]
    pub content: Option<Vec<ContentBlock>>,
    pub ended_at: String,
    pub id: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct RecordEntry {
    #[serde(default)]
    pub cache_read_tokens: Option<u32>,
    #[serde(default)]
    pub cache_write_tokens: Option<u32>,
    pub created_at: String,
    pub id: String,
    #[serde(default)]
    pub input_tokens: Option<u32>,
    #[serde(default)]
    pub output_tokens: Option<u32>,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub prompt: Prompt,
    pub state: State,
    #[serde(default)]
    pub thinking_ended: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct RecoveryPromptEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
    pub text: String,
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde :: Serialize, serde :: Deserialize)]
pub struct Spent {
    #[serde(default)]
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde :: Serialize, serde :: Deserialize)]
pub enum State {
    #[serde(rename = "Done")]
    Done,
    #[serde(rename = "Writing")]
    Writing,
    #[serde(rename = "Cut")]
    Cut,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum Status {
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
pub struct StatusChangedEvent {
    pub agent_id: String,
    #[serde(default)]
    pub inbox_id: Option<String>,
    pub status: Status,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Thinking {
    #[serde(default)]
    pub signature: Option<String>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ThinkingMarkedEvent {
    pub agent_id: String,
    pub ended: bool,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolAnnotateRequest {
    pub agent_id: String,
    pub call_id: String,
    pub is_error: bool,
    pub tool_name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolAnnotateResponse {
    pub content: Vec<ContentBlock>,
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
pub struct ToolFinishedEvent {
    pub agent_id: String,
    pub call_id: String,
    pub content: Vec<ToolResultBlock>,
    pub ended_at: String,
    pub id: String,
    pub is_error: bool,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolOutputEvent {
    pub agent_id: String,
    pub call_id: String,
    pub chunk: String,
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
pub struct ToolStartedEvent {
    pub agent_id: String,
    pub call_id: String,
    pub created_at: String,
    pub id: String,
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct UserPromptEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
    #[serde(default)]
    pub inbox_id: Option<String>,
    pub prompt: Prompt,
}
