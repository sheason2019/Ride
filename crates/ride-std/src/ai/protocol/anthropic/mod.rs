//! Anthropic messages: the request that streams a reply. The wire format lives
//! in `types`.

mod types;

use super::{ToolCalls, parse_frame, parse_frames};
use crate::ai::config::{AuthStyle, ModelConfig, ProviderConfig};
use crate::ai::error::ProviderError;
use crate::ai::types::{Prompt, PromptDelta, Tool};
use types::{Event, Request};

pub(super) fn headers(endpoint: &ProviderConfig, session: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("anthropic-version".into(), "2023-06-01".into()),
        ("x-session-id".into(), session.into()),
    ];
    match endpoint.auth_style {
        AuthStyle::XApiKey => headers.push(("x-api-key".into(), endpoint.api_key.clone())),
        AuthStyle::Bearer => headers.push((
            "authorization".into(),
            format!("Bearer {}", endpoint.api_key),
        )),
    }
    headers
}

pub(super) fn body(model: &ModelConfig, prompts: &[Prompt], tools: &[Tool]) -> serde_json::Value {
    serde_json::to_value(Request::new(model, prompts, tools)).expect("request serializes")
}

pub(super) fn parse(frames: &[String]) -> Result<Vec<PromptDelta>, ProviderError> {
    parse_frames::<Event>(frames)
}

pub(super) fn step(
    calls: &mut ToolCalls,
    data: &str,
) -> Result<Option<Vec<PromptDelta>>, ProviderError> {
    parse_frame::<Event>(calls, data)
}
