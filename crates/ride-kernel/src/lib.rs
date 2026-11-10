//! The agent kernel: the shared types of a conversation and its history, the
//! module traits that plug into an agent's lifecycle, and the [`Kernel`] that
//! collects and boots them.

mod entry;
mod error;
mod event;
mod module;
mod types;

pub use entry::{Body, Compaction, Control, ControlAction, Entry, Notice, State, context, render};
pub use error::AgentError;
pub use event::{Ask, Change, Event, Queued, Status, View};
pub use module::{
    AgentConfig, Answer, CompactionConfig, ConfigModule, EngineModule, Kernel, Module, PlaceImage,
    ProviderModule, ResolveImage, Tool,
};
pub use types::{
    ContentBlock, Effort, FinishReason, ImageSource, ModelConfig, Prompt, PromptDelta, Role,
    Thinking, Tool as ToolSpec, ToolCall, ToolCallArgument, ToolCallStart, ToolResult, Usage,
};
