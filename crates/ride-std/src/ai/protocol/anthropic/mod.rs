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

#[cfg(test)]
mod tests {
    use super::*;

    /// A session id shaped like the ones a run sends.
    const SESSION: &str = "8f14e45f-ceea-467a-9575-4b0e5a1c2d3e";

    fn endpoint(auth_style: AuthStyle) -> ProviderConfig {
        ProviderConfig {
            api_type: crate::ai::config::ApiType::AnthropicMessages,
            base_url: "http://127.0.0.1:9".into(),
            api_key: "the-key".into(),
            auth_style,
        }
    }

    fn header(headers: &[(String, String)], name: &str) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    }

    #[test]
    fn the_key_rides_x_api_key_by_default() {
        let h = headers(&endpoint(AuthStyle::XApiKey), SESSION);
        assert_eq!(header(&h, "x-api-key").as_deref(), Some("the-key"));
        assert_eq!(header(&h, "authorization"), None);
    }

    #[test]
    fn a_bearer_gateway_reads_the_key_off_authorization() {
        let h = headers(&endpoint(AuthStyle::Bearer), SESSION);
        assert_eq!(
            header(&h, "authorization").as_deref(),
            Some("Bearer the-key"),
        );
        assert_eq!(header(&h, "x-api-key"), None);
    }

    #[test]
    fn the_session_rides_x_session_id_and_is_long_enough_to_be_one() {
        let h = headers(&endpoint(AuthStyle::XApiKey), SESSION);
        assert_eq!(header(&h, "x-session-id").as_deref(), Some(SESSION));
        let length = SESSION.len();
        assert!(
            (6..=64).contains(&length),
            "a session of {length} characters is one a gateway may refuse",
        );
    }
}
