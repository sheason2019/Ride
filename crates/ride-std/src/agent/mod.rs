//! A stateful agent that runs on its own. It is a task, the one writer of
//! its state, driven through an [`Agent`] handle and booted by a [`Kernel`]
//! over its [`Engine`].

mod agent;
pub(crate) mod entry;

pub use crate::kernel_types::{
    AgentConfig, AgentError, AgentTool as Tool, Answer, Ask, Body, Change, Compaction,
    CompactionConfig, ConfigModule, Control, ControlAction, EngineModule, Entry,
    EntryState as State, Event, Kernel, Module, Notice, PlaceImage, ProviderModule, Queued,
    ResolveImage, Status, ToolSpec, View, context, render,
};
pub use agent::{Agent, Engine};
