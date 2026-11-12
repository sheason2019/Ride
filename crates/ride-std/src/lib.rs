//! Pure WIT/Wasm Ride standard library (`ride-std`), merging `ai`, `agent`,
//! `runtime`, and `daemon` (both `Kernel` server and `Client` local-first sync)
//! into a single WASIp3 component loaded and hosted by `ride-kernel`.

pub mod agent;
pub mod ai;
pub mod daemon;
pub mod events;
pub mod host_fs;
pub mod rt;
pub mod runtime;
mod typed_exports;
mod wasi_http;
mod wasm_client;
mod wasm_server;

pub const PROTOCOL_VERSION: &str = "0.1.0";

pub use ai::{
    ApiType, AuthStyle, ContentBlock, Effort, FinishReason, ImageSource, ModelConfig,
    ProviderConfig, Role, Thinking, ToolCall, ToolCallArgument, ToolCallStart, ToolResult,
    ToolSpec, Usage,
};
pub use daemon::{
    Cache, DEFAULT_PORT, DaemonClient, DaemonConfig, Failure, RidePaths, SettingsFile,
    StreamErrors, WorkspaceOpenInit, agents, bundles, commands, daemon_url, declare_machine,
    health, http, is_loopback, local_url, media, prompts, tools, view,
};
pub use runtime::{
    AgentError, AgentRuntime, AgentRuntimeEvent, AgentSelf, Compaction, Conversation, History,
    ImportSummary, InboxEntry, InboxItem, MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, MemoryNode, MemoryRead,
    Notice, PersonaState, Prompt, Ride, RideConfig, RideConfigPatch, RideError, Sender, SenderInfo,
    Settings, Spent, State, Status, ToolOutputDelta, config, content_path, image_type,
    is_safe_relative, media_type, memory_tree, prompt_blocks, slash, store,
};

wit_bindgen::generate!({
    path: "../ride-kernel/wit",
    world: "std-guest-all",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use ride::kernel::types::BusError;
pub use ride::kernel::ui::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, ChatImage, ChatPart,
    ChatRow, InboxLine, MenuAnswer, MenuItem, MenuKind, ModelView, ResourceSnapshot, RowSlot,
    SenderView, WithdrawnView,
};

impl BusError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message).with_status(400)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new("unauthorized", message).with_status(401)
    }

    pub fn not_found(target: impl AsRef<str>) -> Self {
        Self::new(
            "not_found",
            format!("no module handles `{}`", target.as_ref()),
        )
        .with_status(404)
    }

    pub fn trapped(module_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new("module_trapped", message)
            .with_status(500)
            .with_detail(module_name)
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn reason(&self) -> String {
        self.message.clone()
    }

    pub fn is_unreachable(&self) -> bool {
        self.code == "daemon_unreachable"
    }
}

impl From<String> for BusError {
    fn from(message: String) -> Self {
        Self::internal(message)
    }
}

impl From<&str> for BusError {
    fn from(message: &str) -> Self {
        Self::internal(message)
    }
}

impl Default for ResourceSnapshot {
    fn default() -> Self {
        Self {
            pid: 0,
            process_cpu_pct: 0.0,
            process_mem_bytes: 0,
            host_cpu_pct: 0.0,
            host_mem_used_bytes: 0,
        }
    }
}

impl Default for ChatImage {
    fn default() -> Self {
        Self {
            url: String::new(),
            width: None,
            height: None,
        }
    }
}

impl Default for ChatPart {
    fn default() -> Self {
        Self {
            kind: String::new(),
            text: None,
            name: None,
            streaming: false,
            block: None,
            ended: false,
            started_at: None,
            ended_at: None,
            call: None,
            output: None,
            stderr: None,
            verb: None,
            category: None,
            target: None,
            detail: None,
            connection: None,
            budget_ms: None,
            location: None,
            tag: None,
            arguments: None,
            sizes_json: None,
            exit_code: None,
            cut: false,
            reference_images: 0,
            elapsed_ms: None,
            running: false,
            unfinished: false,
            since: None,
            url: None,
            alt: None,
            width: None,
            height: None,
            size: None,
            questions: None,
            outcome: None,
            answers: None,
            notice: None,
            failed: false,
        }
    }
}

impl Default for ChatRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            role: String::new(),
            sender: None,
            live: false,
            cut: false,
            images: Vec::new(),
            parts: Vec::new(),
        }
    }
}

pub struct StdComponent;

export!(StdComponent);
