//! OpenAI chat completions: the request that streams a reply. The wire format
//! lives in `types`.

mod types;

use super::sse;
use crate::config::{ModelConfig, ProviderConfig};
use crate::error::ProviderError;
use crate::types::{Prompt, PromptDelta, Tool};
use futures::stream::BoxStream;
use types::{Chunk, Request};

/// Stream the reply to `prompts` under `tools` from `endpoint`.
pub(super) fn stream(
    http: &reqwest::Client,
    endpoint: &ProviderConfig,
    model: &ModelConfig,
    prompts: &[Prompt],
    tools: &[Tool],
) -> BoxStream<'static, Result<PromptDelta, ProviderError>> {
    let request = http
        .post(format!("{}/chat/completions", endpoint.base_url))
        .bearer_auth(&endpoint.api_key)
        .json(&Request::new(model, prompts, tools));
    sse::<Chunk>(request)
}
