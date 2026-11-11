//! Unified Ride standard library (`ride-std`), merging `ai`, `agent`,
//! `runtime`, and `daemon` into a single WASIp3 component loaded and hosted by
//! `ride-kernel`.

pub mod agent;
pub mod ai;
pub mod daemon;
pub mod host_io;
pub mod kernel_types;
pub mod rt;
pub mod runtime;
mod wasm_server;

pub use daemon::{
    Cache, DEFAULT_PORT, Daemon, DaemonClient, DaemonConfig, DaemonError, Failure, RidePaths,
    SettingsFile, StreamErrors, agents, bundles, commands, credential, daemon_url, declare_machine,
    find_ride_std_wasm, health, http, is_loopback, local_url, media, narrators, prompts, stories,
    tools, view,
};
pub use kernel_types::{
    ApiType, AuthStyle, BundleManifest, BundleTargets, ContentBlock, Effort, FinishReason,
    ImageSource, ModelConfig, PROTOCOL_VERSION, ProviderConfig, Role, Thinking, ToolCall,
    ToolCallArgument, ToolCallStart, ToolResult, ToolSpec, Usage,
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
});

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
