//! Unified Ride standard library (`ride-std`), merging `ai`, `agent`,
//! `runtime`, and `daemon` into a single WASIp3 component loaded and hosted by
//! `ride-kernel`.

pub mod agent;
pub mod ai;
pub mod daemon;
pub mod rt;
pub mod runtime;
mod wasm_server;

pub const PROTOCOL_VERSION: &str = "0.1.0";

pub use ai::{
    ApiType, AuthStyle, ContentBlock, Effort, FinishReason, ImageSource, ModelConfig,
    ProviderConfig, Role, Thinking, ToolCall, ToolCallArgument, ToolCallStart, ToolResult,
    ToolSpec, Usage,
};
pub use daemon::{
    Cache, DEFAULT_PORT, Daemon, DaemonClient, DaemonConfig, DaemonError, Failure, RidePaths,
    SettingsFile, StreamErrors, agents, bundles, commands, credential, daemon_url, declare_machine,
    find_ride_std_wasm, health, http, is_loopback, local_url, media, narrators, prompts, stories,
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
        Eq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use ride::kernel::types::{BundleManifest, BundleTargets, Capability, ModuleTarget};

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

    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.body).map_err(|err| err.to_string())
    }
}

pub struct StdComponent;

impl Guest for StdComponent {
    fn manifest() -> ModuleManifest {
        wasm_server::build_manifest()
    }

    async fn call(target: String, input: Frame) -> Result<Frame, String> {
        wasm_server::handle_call(target, input).await
    }

    async fn open(
        target: String,
        input: Frame,
    ) -> Result<wit_bindgen::StreamReader<Frame>, String> {
        wasm_server::handle_open(target, input).await
    }

    async fn on_event(topic: String, event: Frame) -> Result<Frame, String> {
        wasm_server::handle_on_event(topic, event).await
    }
}

export!(StdComponent);
