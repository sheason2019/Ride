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
        "ride:kernel/types@0.1.0/module-target": [#[serde(rename_all = "snake_case")]],
        "ride:kernel/types@0.1.0/module-phase": [#[serde(rename_all = "snake_case")]],
    },
});

mod ui_wit {
    wit_bindgen::generate!({
        path: "../ride-kernel/wit",
        world: "ui-contract",
        generate_all,
        generate_unused_types: true,
        additional_derives: [
            PartialEq,
            serde::Serialize,
            serde::Deserialize,
        ],
        additional_type_attributes: {
            "ride:kernel/ui@0.1.0/menu-kind": [#[serde(rename_all = "snake_case")]],
        },
    });
}

pub use ride::kernel::types::{Capability, ModulePhase, ModuleTarget};
pub use ui_wit::ride::kernel::ui::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, ChatImage, ChatPart,
    ChatRow, InboxLine, MenuAnswer, MenuItem, MenuKind, ModelView, NarratorView, ResourceSnapshot,
    RowSlot, SenderView, WithdrawnView,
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
            format!("no module provides `{}`", target.as_ref()),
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

impl Default for CallContext {
    fn default() -> Self {
        Self {
            trace_id: String::new(),
            caller: String::new(),
            chain_id: 0,
            chain_step: 0,
            bag: Vec::new(),
        }
    }
}

impl CallContext {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.bag
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: impl Into<String>, val: impl Into<String>) {
        let key = key.into();
        let val = val.into();
        if let Some(entry) = self.bag.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = val;
        } else {
            self.bag.push((key, val));
        }
    }

    pub fn with(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.set(key, val);
        self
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

    pub fn json<T: serde::Serialize>(head: impl Into<String>, value: &T) -> Result<Self, BusError> {
        let body = serde_json::to_vec(value).map_err(|err| BusError::internal(err.to_string()))?;
        Ok(Self {
            head: head.into(),
            body,
        })
    }

    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<SelfType<T>, BusError> {
        serde_json::from_slice(&self.body).map_err(|err| BusError::internal(err.to_string()))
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

    async fn call(_ctx: CallContext, target: String, input: Frame) -> Result<Frame, BusError> {
        if target.starts_with("client.")
            || (target == "__ride_pump" && ride::kernel::bus::host_target() == ModuleTarget::Client)
        {
            wasm_client::handle_call(target, input).await
        } else {
            wasm_server::handle_call(target, input).await
        }
    }

    async fn open(
        _ctx: CallContext,
        target: String,
        input: Frame,
    ) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
        if target.starts_with("client.") {
            wasm_client::handle_open(target, input).await
        } else {
            wasm_server::handle_open(target, input).await
        }
    }

    async fn on_event(_ctx: CallContext, topic: String, event: Frame) {
        wasm_server::handle_on_event(topic, event).await;
    }
}

export!(StdComponent);
