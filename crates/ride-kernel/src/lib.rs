//! The agent kernel: the shared types of a conversation and its history, the
//! declarative [`BusModule`] / [`Bundle`] / [`Orchestrator`] contracts of
//! `ride:kernel@0.1.0` (WASIp3), and the [`Kernel`] that boots an agent over
//! them.

mod entry;
mod error;
mod event;
pub mod host;
mod module;
mod types;
pub mod wasm;

pub use entry::{Body, Compaction, Control, ControlAction, Entry, Notice, State, context, render};
pub use error::AgentError;
pub use event::{Ask, Change, ChangeRecord, Event, Queued, Status, View};
pub use module::{
    AgentConfig, Answer, CompactionConfig, ConfigModule, EngineModule, Kernel, Module, PlaceImage,
    ProviderModule, ResolveImage, Tool,
};
pub use types::{
    ApiType, AuthStyle, ContentBlock, Effort, FinishReason, ImageSource, ModelConfig, Prompt,
    PromptDelta, ProviderConfig, Role, Thinking, Tool as ToolSpec, ToolCall, ToolCallArgument,
    ToolCallStart, ToolResult, Usage,
};
pub use wasm::{
    Bundle, BundleManifest, BundleTargets, Bus, BusLifecycle, BusModule, BusProviderRequest,
    Capability, Frame, ModuleManifest, ModuleTarget, Orchestrator, PROTOCOL_VERSION, ToolBusModule,
    WIT_DEFINITION, WasmModule, WasmRuntime, bindings,
};
