//! OpenAI chat completions: the request that streams a reply. The wire format
//! lives in `types`.

mod types;

use super::{ToolCalls, parse_frame};
use crate::protocol::ProviderError;
use crate::ride::std_provider::types::ModelConfig;
use crate::ride::std_provider::types::{Prompt, ToolSpec as Tool};
use types::{Chunk, Request};

pub(super) fn body(
    model: &ModelConfig,
    prompts: &[Prompt],
    tools: &[Tool],
    disable_tools: bool,
) -> String {
    serde_json::to_string(&Request::new(model, prompts, tools, disable_tools))
        .expect("request serializes")
}

pub(super) fn step(calls: &mut ToolCalls, data: &str) -> Result<super::Step, ProviderError> {
    parse_frame::<Chunk>(calls, data)
}
