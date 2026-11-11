//! OpenAI chat completions: the request that streams a reply. The wire format
//! lives in `types`.

mod types;

use super::{ToolCalls, parse_frame, parse_frames};
use crate::ai::config::ModelConfig;
use crate::ai::error::ProviderError;
use crate::ai::types::{Prompt, PromptDelta, Tool};
use types::{Chunk, Request};

pub(super) fn body(model: &ModelConfig, prompts: &[Prompt], tools: &[Tool]) -> serde_json::Value {
    serde_json::to_value(Request::new(model, prompts, tools)).expect("request serializes")
}

pub(super) fn parse(frames: &[String]) -> Result<Vec<PromptDelta>, ProviderError> {
    parse_frames::<Chunk>(frames)
}

pub(super) fn step(
    calls: &mut ToolCalls,
    data: &str,
) -> Result<Option<Vec<PromptDelta>>, ProviderError> {
    parse_frame::<Chunk>(calls, data)
}
