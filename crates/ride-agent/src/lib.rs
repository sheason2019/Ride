//! A stateful agent that runs on its own. It is a task, the one writer of
//! its state, driven through an [`Agent`] handle and booted by a [`Kernel`]
//! over its [`Engine`].

mod agent;
mod entry;

pub use agent::{Agent, AgentLoopModule, Engine};
pub use ride_kernel::{
    AgentConfig, AgentError, Answer, Ask, Body, Change, Compaction, CompactionConfig, ConfigModule,
    Control, ControlAction, EngineModule, Entry, Event, Kernel, Module, Notice, PlaceImage,
    ProviderModule, Queued, ResolveImage, State, Status, Tool, View, render,
};
