//! A small client for chat models behind three wire protocols.
//!
//! `Protocol::new` binds a `ProviderConfig` to its protocol. `stream` takes a
//! `ModelConfig`, a list of `Prompt`s and a list of `Tool`s, and gives back a
//! stream of `PromptDelta`s.

mod config;
mod error;
mod protocol;
mod types;

pub use config::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
pub use error::ProviderError;
pub use protocol::Protocol;
pub use ride_kernel::ProviderModule;
pub use types::{
    ContentBlock, FinishReason, ImageSource, Prompt, PromptDelta, Role, Thinking, Tool, ToolCall,
    ToolCallArgument, ToolCallStart, ToolResult, Usage,
};
