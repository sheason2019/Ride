//! Serde DTOs for `ride-std-client` RPC & stream payloads consumed by `/chat`.

use serde::Deserialize;

pub const CLIENT_BUNDLE: &str = "ride-std";
pub const CLIENT_MODULE: &str = "ride-std-client";
pub const CLIENT_STREAM: &str = "ride-std::client::stream";
pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub busy: bool,
    pub interrupted: bool,
    pub failed: Option<String>,
    pub state_label: String,
    pub context_label: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SlashCommandItem {
    pub name: String,
    pub usage: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct InboxItem {
    pub text: String,
    pub media: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LiveState {
    pub inbox: Vec<InboxItem>,
    pub busy: bool,
    pub state_label: Option<String>,
    pub started: bool,
    pub row_count: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ClientSnapshot {
    pub agents: Vec<AgentInfo>,
    pub commands: Vec<SlashCommandItem>,
    pub selected: Option<String>,
    pub live_state: LiveState,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepMove {
    Whole,
    Moved { data: MovedData },
    Live,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MovedData {
    pub listing: Option<usize>,
    pub changed: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientStreamEvent {
    Agents {
        data: Vec<AgentInfo>,
    },
    Models,
    Commands {
        data: Vec<SlashCommandItem>,
    },
    ConversationStep {
        selected: Option<String>,
        step: StepMove,
        live: LiveState,
    },
    Error {
        error: StreamErrorDetail,
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StreamErrorDetail {
    pub code: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum PromptRole {
    User,
    Assistant,
    Report,
    Compaction,
    Notice,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum PromptStatus {
    Streaming,
    Complete,
    Interrupted,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SenderView {
    pub label: String,
    pub sent_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ContentPart {
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThinkingPart {
    pub text: String,
    pub ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ToolStatus {
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Unfinished,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolPart {
    pub name: String,
    pub verb: Option<String>,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub tail_preview: bool,
    pub arguments: Option<String>,
    pub output: Option<String>,
    pub stderr: Option<String>,
    pub exit_code: Option<i32>,
    pub status: ToolStatus,
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VideoPart {
    pub url: String,
    pub alt: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FilePart {
    pub url: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub enum NoticePart {
    Interrupted,
    Failed(String),
}

#[derive(Debug, Clone, Deserialize)]
pub enum ChatPart {
    Content(ContentPart),
    Thinking(ThinkingPart),
    Tool(ToolPart),
    Video(VideoPart),
    File(FilePart),
    Notice(NoticePart),
}

#[derive(Debug, Clone, Deserialize)]
pub struct PromptView {
    pub id: String,
    pub role: PromptRole,
    pub status: PromptStatus,
    pub sender: Option<SenderView>,
    #[serde(default)]
    pub images: Vec<serde_json::Value>,
    #[serde(default)]
    pub parts: Vec<ChatPart>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WithdrawReply {
    pub text: String,
}

pub fn translate_agent_status(raw: &str) -> &str {
    match raw {
        "idle" => "空闲",
        "answering" => "回复中",
        "compacting" => "压缩中",
        "interrupted" => "已中断",
        "failed" => "失败",
        other => other,
    }
}
