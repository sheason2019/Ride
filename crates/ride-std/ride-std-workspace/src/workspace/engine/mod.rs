//! The agent engine's contracts, as the workspace spells them. The
//! vocabulary, the recovery helpers, and the trait layer itself live in
//! `ride-std-core`; the loop that runs them lives in the agent module, and
//! what the workspace still owns of the engine is the store side — the
//! entries' row conversions and the hosts the loop's frames land on.

pub use ride_std_core::engine::{
    AgentConfig, AgentError, Ask, Body, BootMode, Change, ChangeRecord, Compaction,
    CompactionConfig, ConfigModule, EngineModule, EngineTool, Entry, Event, Kernel, Module, Notice,
    PlaceImage, ProviderModule, Queued, RecoveryAction, ResolveImage, Sender, SenderInfo, State,
    Status, View, any_read, context, interrupted, interrupted_preserving_output, last_prompt, owed,
    owed_after_tool_results, render,
};

/// The tool contract the workspace's factories spell: the loop calls one by
/// id, and it answers whole or errors.
pub type Answer = Result<Vec<ride_std_core::types::ContentBlock>, Box<dyn Error + Send + Sync>>;

pub use ride_std_core::engine::EngineTool as Tool;

use std::error::Error;
