//! Module AsyncAPI wire contract types and channel constants.
//!
//! Aligned with `module.json` (inspect bundled contract via `ride module bundle`).

pub mod channels {
    pub const AGENT_AGENTS_LIVE: &str = "agent/agents/live";
    pub const AGENT_EVENTS_CATCHUP: &str = "agent/events/catchup";
    pub fn agent_events_live(agent_id: &str) -> String {
        debug_assert!(
            !agent_id.is_empty() && !agent_id.contains('/') && !agent_id.contains('*'),
            "invalid channel segment param"
        );
        format!("agent/events/live/{}", agent_id)
    }
    pub const AGENT_EVENTS_PAGE: &str = "agent/events/page";
    pub const AGENT_MEDIA_READ: &str = "agent/media/read";
    pub const AGENT_MEDIA_WRITE: &str = "agent/media/write";
    pub const AGENT_SESSION_API: &str = "agent/session/api";
    pub const KERNEL_EXT_LICENSES: &str = "kernel/ext/licenses";
    pub const KERNEL_LINK_UP: &str = "kernel/link/up";
    pub const PEER_EXT_CHANGED: &str = "peer/ext/changed";
    pub const PEER_EXT_CHROME: &str = "peer/ext/chrome";
    pub const PEER_EXT_COMMAND_RUN: &str = "peer/ext/command-run";
    pub const PEER_EXT_COMMANDS: &str = "peer/ext/commands";
    pub const PEER_EXT_DECORATE_AGENTS: &str = "peer/ext/decorate-agents";
    pub const PEER_EXT_DECORATE_ROW: &str = "peer/ext/decorate-row";
    pub const PEER_EXT_PANEL_ACTION: &str = "peer/ext/panel-action";
    pub const PEER_EXT_PANELS: &str = "peer/ext/panels";
    pub const PEER_EXT_PROMPT_INGEST: &str = "peer/ext/prompt-ingest";
    pub const PEER_MEDIA_READ: &str = "peer/media/read";
    pub const PEER_SESSION_CONTROL: &str = "peer/session/control";
    pub const PEER_SESSION_READ: &str = "peer/session/read";
    pub const PEER_SESSION_STREAM: &str = "peer/session/stream";
    pub const PROVIDER_CATALOG_READ: &str = "provider/catalog/read";
    pub const PROVIDER_CATALOG_RELOAD: &str = "provider/catalog/reload";
    pub const PROVIDER_MODELS_LIVE: &str = "provider/models/live";
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum AgentChange {
    #[serde(rename = "Snapshot")]
    Snapshot(Vec<AgentInfo>),
    #[serde(rename = "Changed")]
    Changed(Box<AgentInfo>),
    #[serde(rename = "Removed")]
    Removed(String),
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
pub struct AgentInfo {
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ApiError {
    pub message: String,
    pub status: u16,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ApiReply {
    #[serde(rename = "Views")]
    Views(Vec<AgentInfo>),
    #[serde(rename = "View")]
    View(Box<AgentInfo>),
    #[serde(rename = "ItemId")]
    ItemId(String),
    #[serde(rename = "Withdrawn")]
    Withdrawn(Option<InboxEntry>),
    #[serde(rename = "Deleted")]
    Deleted(String),
    #[serde(rename = "Done")]
    Done,
    #[serde(rename = "Text")]
    Text(Option<String>),
    #[serde(rename = "Records")]
    Records(Vec<RecordEntry>),
    #[serde(rename = "Entry")]
    Entry(Option<RecordEntry>),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ApiRequest {
    #[serde(rename = "Create")]
    Create(CreateRequest),
    #[serde(rename = "Get")]
    Get(GetRequest),
    #[serde(rename = "ListAgents")]
    ListAgents,
    #[serde(rename = "Put")]
    Put(PutRequest),
    #[serde(rename = "Delete")]
    Delete(String),
    #[serde(rename = "Post")]
    Post(PostRequest),
    #[serde(rename = "Interrupt")]
    Interrupt(String),
    #[serde(rename = "Compact")]
    Compact(String),
    #[serde(rename = "Withdraw")]
    Withdraw(WithdrawRequest),
    #[serde(rename = "SendNow")]
    SendNow(SendNowRequest),
    #[serde(rename = "LastAnswer")]
    LastAnswer(String),
    #[serde(rename = "Page")]
    Page(PageRead),
    #[serde(rename = "RecordById")]
    RecordById(RecordByIdRead),
    #[serde(rename = "Search")]
    Search(SearchRead),
    #[serde(rename = "ExtStateGet")]
    ExtStateGet(ExtStateKey),
    #[serde(rename = "ExtStateSet")]
    ExtStateSet(ExtStateWrite),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum ApiResponse {
    #[serde(rename = "Ok")]
    Ok(ApiReply),
    #[serde(rename = "Err")]
    Err(Failure),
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
pub struct Base64Image {
    pub data: String,
    pub media_type: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct CatalogResponse {
    pub models: Vec<PublicModel>,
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
pub struct ConversationSnapshot {
    pub agent_id: String,
    pub doc_id: u64,
    pub inbox: Vec<MessageDraft>,
    pub is_busy: bool,
    pub row_count: u64,
    #[serde(default)]
    pub state_label: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct CreateRequest {
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub extra_json: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct DraftDeltaEvent {
    pub agent_id: String,
    pub delta: PromptDelta,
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
pub struct ExtStateKey {
    pub agent_id: String,
    pub namespace: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ExtStateWrite {
    pub agent_id: String,
    pub namespace: String,
    pub value_json: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ExternalError {
    pub code: String,
    #[serde(default)]
    pub detail: Option<String>,
    pub message: String,
    #[serde(default)]
    pub status: Option<u16>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct Failure {
    pub code: String,
    #[serde(default)]
    pub detail: Option<String>,
    pub message: String,
    #[serde(default)]
    pub status: Option<u16>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum FieldPatch {
    #[serde(rename = "Clear")]
    Clear,
    #[serde(rename = "Set")]
    Set(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct FilePart {
    pub name: String,
    #[serde(default)]
    pub size: Option<u64>,
    pub url: String,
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
pub struct FoldedPart {
    pub badges: Vec<SlotBadge>,
    pub header: String,
    pub header_i18n: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub summary: Option<String>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct GetRequest {
    pub id: String,
    pub open: bool,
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
pub struct NoticeAppendedEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub message: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub enum NoticePart {
    #[serde(rename = "Interrupted")]
    Interrupted,
    #[serde(rename = "Failed")]
    Failed(String),
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct OwedToolResultsEvent {
    pub agent_id: String,
    pub created_at: String,
    pub id: String,
    pub results: Vec<ToolResult>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PageRead {
    pub agent_id: String,
    #[serde(default)]
    pub before: Option<String>,
    pub limit: u32,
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
pub enum PeerError {
    #[serde(rename = "Unauthorized")]
    Unauthorized(String),
    #[serde(rename = "Transport")]
    Transport(String),
    #[serde(rename = "Api")]
    Api(ApiError),
    #[serde(rename = "Stream")]
    Stream(String),
    #[serde(rename = "Credential")]
    Credential(String),
    #[serde(rename = "InvalidUrl")]
    InvalidUrl(String),
    #[serde(rename = "InvalidRequest")]
    InvalidRequest(String),
    #[serde(rename = "AgentBusy")]
    AgentBusy(String),
    #[serde(rename = "UnknownAgent")]
    UnknownAgent(String),
    #[serde(rename = "UnknownAsset")]
    UnknownAsset(String),
    #[serde(rename = "AgentNameTaken")]
    AgentNameTaken(String),
    #[serde(rename = "UnknownModel")]
    UnknownModel(String),
    #[serde(rename = "NoModel")]
    NoModel(String),
    #[serde(rename = "UnknownRecord")]
    UnknownRecord(String),
    #[serde(rename = "UnknownCommand")]
    UnknownCommand(String),
    #[serde(rename = "Usage")]
    Usage(String),
    #[serde(rename = "Closed")]
    Closed(String),
    #[serde(rename = "Uninitialized")]
    Uninitialized(String),
    #[serde(rename = "Other")]
    Other(ExternalError),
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PostRequest {
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub extra_json: Option<String>,
    pub id: String,
    pub notification: bool,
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct PutRequest {
    #[serde(default)]
    pub avatar: Option<FieldPatch>,
    #[serde(default)]
    pub description: Option<FieldPatch>,
    #[serde(default)]
    pub effort: Option<FieldPatch>,
    #[serde(default)]
    pub extra_json: Option<FieldPatch>,
    #[serde(default)]
    pub group: Option<FieldPatch>,
    pub id: String,
    #[serde(default)]
    pub model: Option<FieldPatch>,
    #[serde(default)]
    pub name: Option<String>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct RecordByIdRead {
    pub agent_id: String,
    pub id: String,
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct RowsMove {
    pub changed: Vec<u64>,
    #[serde(default)]
    pub listing: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct SearchRead {
    pub agent_id: String,
    pub limit: u32,
    pub query: String,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct SendNowRequest {
    pub agent_id: String,
    pub item_id: String,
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct StartAgentRequest {
    pub draft: MessageDraft,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub name: String,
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
pub struct ToolSection {
    pub label: String,
    pub text: String,
    pub tone: BadgeTone,
}
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct ToolStartedEvent {
    pub agent_id: String,
    pub call_id: String,
    pub created_at: String,
    pub id: String,
    pub name: String,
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
#[derive(Debug, Clone, PartialEq, serde :: Serialize, serde :: Deserialize)]
pub struct WithdrawRequest {
    pub agent_id: String,
    #[serde(default)]
    pub item_id: Option<String>,
}
