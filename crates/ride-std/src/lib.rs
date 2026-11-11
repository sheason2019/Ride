//! Pure WIT/Wasm Ride standard library (`ride-std`), merging `ai`, `agent`,
//! `runtime`, and `daemon` (both `Kernel` server and `Client` local-first sync)
//! into a single WASIp3 component loaded and hosted by `ride-kernel`.

pub mod agent;
pub mod ai;
pub mod daemon;
pub mod rt;
pub mod runtime;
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
    StreamErrors, WorkspaceOpenInit, agents, bundles, commands, credential, daemon_url,
    declare_machine, health, http, is_loopback, local_url, media, narrators, prompts, stories,
    tools, view,
};
pub use runtime::{
    AgentError, AgentRuntime, AgentRuntimeEvent, AgentSelf, Compaction, Control, ControlAction,
    Conversation, History, ImportSummary, InboxEntry, InboxItem, LogEntry, LogFilter, LogKind,
    LogPage, LogScope, LogSource, MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, MemoryNode, MemoryRead, Notice,
    PersonaState, Prompt, Ride, RideConfig, RideConfigPatch, RideError, Sender, SenderInfo,
    Settings, Spent, State, Status, ToolOutputDelta, config, content_path, image_type,
    is_safe_relative, log_page, media_type, memory_tree, narrator_control, prompt_blocks, say,
    slash, store,
};

wit_bindgen::generate!({
    path: "../ride-kernel/wit",
    world: "module",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
    additional_type_attributes: {
        "ride:kernel/types@0.1.0/menu-kind": [#[serde(rename_all = "snake_case")]],
        "ride:kernel/types@0.1.0/module-target": [#[serde(rename_all = "snake_case")]],
    },
});

pub use ride::kernel::types::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, BundleManifest,
    BundleTargets, Capability, ChatImage, ChatPart, ChatRow, ClientFailure, InboxLine, MenuAnswer,
    MenuItem, MenuKind, ModelView, ModuleTarget, NarratorView, ResourceSnapshot, RowSlot,
    SenderView, StreamErrorsView, WithdrawnView,
};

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
            avatar: None,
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
            action: None,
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

impl Default for Frame {
    fn default() -> Self {
        Self {
            head: String::new(),
            body: Vec::new(),
        }
    }
}

impl Frame {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn new(head: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            head: head.into(),
            body: body.into(),
        }
    }

    pub fn json<T: serde::Serialize>(head: impl Into<String>, value: &T) -> Result<Self, String> {
        let body = serde_json::to_vec(value).map_err(|err| err.to_string())?;
        Ok(Self {
            head: head.into(),
            body,
        })
    }

    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<SelfType<T>, String> {
        serde_json::from_slice(&self.body).map_err(|err| err.to_string())
    }
}

type SelfType<T> = T;

pub struct StdComponent;

impl Guest for StdComponent {
    fn manifest() -> ModuleManifest {
        match ride::kernel::bus::host_target() {
            ModuleTarget::Client => wasm_client::build_manifest(),
            _ => wasm_server::build_manifest(),
        }
    }

    async fn call(target: String, input: Frame) -> Result<Frame, String> {
        if target.starts_with("client.")
            || (target == "__ride_pump" && ride::kernel::bus::host_target() == ModuleTarget::Client)
        {
            wasm_client::handle_call(target, input).await
        } else {
            wasm_server::handle_call(target, input).await
        }
    }

    async fn open(
        target: String,
        input: Frame,
    ) -> Result<wit_bindgen::StreamReader<Frame>, String> {
        if target.starts_with("client.") {
            wasm_client::handle_open(target, input).await
        } else {
            wasm_server::handle_open(target, input).await
        }
    }

    async fn on_event(topic: String, event: Frame) -> Result<Frame, String> {
        wasm_server::handle_on_event(topic, event).await
    }
}

export!(StdComponent);
