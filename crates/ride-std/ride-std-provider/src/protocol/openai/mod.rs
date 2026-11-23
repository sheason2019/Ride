//! OpenAI chat completions: the request that streams a reply. The wire format
//! lives in `types`.

mod types;

use super::{ToolCalls, parse_frame};
use ride_std_core::error::ProviderError;
use ride_std_core::types::ModelConfig;
use ride_std_core::types::{Prompt, Tool};
use types::{Chunk, Request};

pub(super) fn body(
    model: &ModelConfig,
    prompts: &[Prompt],
    tools: &[Tool],
    disable_tools: bool,
) -> serde_json::Value {
    serde_json::to_value(Request::new(model, prompts, tools, disable_tools))
        .expect("request serializes")
}

pub(super) fn step(calls: &mut ToolCalls, data: &str) -> Result<super::Step, ProviderError> {
    parse_frame::<Chunk>(calls, data)
}
