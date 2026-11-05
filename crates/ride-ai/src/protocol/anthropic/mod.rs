//! Anthropic messages: the request that streams a reply. The wire format lives
//! in `types`.

mod types;

use super::sse;
use crate::config::{AuthStyle, ModelConfig, ProviderConfig};
use crate::error::ProviderError;
use crate::types::{Prompt, PromptDelta, Tool};
use futures::stream::BoxStream;
use types::{Event, Request};

/// Stream the reply to `prompts` under `tools` from `endpoint`.
pub(super) fn stream(
    http: &reqwest::Client,
    endpoint: &ProviderConfig,
    model: &ModelConfig,
    session: &str,
    prompts: &[Prompt],
    tools: &[Tool],
) -> BoxStream<'static, Result<PromptDelta, ProviderError>> {
    sse::<Event>(request(http, endpoint, model, session, prompts, tools))
}

/// The request that asks `endpoint` for `model`'s reply to `prompts` under
/// `tools`. The API key rides the header the endpoint reads it off: the
/// official API takes `x-api-key`, bearer gateways take `Authorization`.
/// Every request names its session: gateways route by it
/// (`x-opencode-session`, `x-session-id` — one stable value each), and the
/// official APIs ignore a session they do not know, so one header serves
/// them all.
///
/// The value is the conversation's own id. A gateway may read this header as
/// a request id and hold it to a length — GLM answers one shorter than six
/// characters with `1214`, and `ride` is four — so it is a UUID rather than a
/// name.
fn request(
    http: &reqwest::Client,
    endpoint: &ProviderConfig,
    model: &ModelConfig,
    session: &str,
    prompts: &[Prompt],
    tools: &[Tool],
) -> reqwest::RequestBuilder {
    let request = http
        .post(format!("{}/v1/messages", endpoint.base_url))
        .header("anthropic-version", "2023-06-01")
        .header("x-session-id", session)
        .json(&Request::new(model, prompts, tools));
    match endpoint.auth_style {
        AuthStyle::XApiKey => request.header("x-api-key", &endpoint.api_key),
        AuthStyle::Bearer => request.bearer_auth(&endpoint.api_key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderMap;

    /// A session id shaped like the ones a run sends.
    const SESSION: &str = "8f14e45f-ceea-467a-9575-4b0e5a1c2d3e";

    fn endpoint(auth_style: AuthStyle) -> ProviderConfig {
        ProviderConfig {
            api_type: crate::config::ApiType::AnthropicMessages,
            base_url: "http://127.0.0.1:9".into(),
            api_key: "the-key".into(),
            auth_style,
        }
    }

    fn headers(auth_style: AuthStyle) -> HeaderMap {
        let http = reqwest::Client::new();
        let model = ModelConfig {
            id: "the-model".into(),
            max_output_tokens: 16,
            effort: None,
        };
        request(&http, &endpoint(auth_style), &model, SESSION, &[], &[])
            .build()
            .expect("the request builds")
            .headers()
            .clone()
    }

    fn header(headers: &HeaderMap, name: &str) -> Option<String> {
        headers
            .get(name)
            .map(|value| value.to_str().expect("a header reads as text").to_string())
    }

    #[test]
    fn the_key_rides_x_api_key_by_default() {
        let headers = headers(AuthStyle::XApiKey);
        assert_eq!(header(&headers, "x-api-key").as_deref(), Some("the-key"));
        assert_eq!(header(&headers, "authorization"), None);
    }

    #[test]
    fn a_bearer_gateway_reads_the_key_off_authorization() {
        let headers = headers(AuthStyle::Bearer);
        assert_eq!(
            header(&headers, "authorization").as_deref(),
            Some("Bearer the-key"),
        );
        assert_eq!(header(&headers, "x-api-key"), None);
    }

    /// GLM reads `x-session-id` as its request id and refuses one shorter than
    /// six characters (`1214`). A fixed name like `ride` is four, so every
    /// request to it fails; the session a run sends is a UUID, and this is the
    /// check that keeps it one.
    #[test]
    fn the_session_rides_x_session_id_and_is_long_enough_to_be_one() {
        let headers = headers(AuthStyle::XApiKey);
        assert_eq!(header(&headers, "x-session-id").as_deref(), Some(SESSION));
        let length = SESSION.len();
        assert!(
            (6..=64).contains(&length),
            "a session of {length} characters is one a gateway may refuse",
        );
    }

    #[test]
    fn an_absent_auth_header_in_config_means_x_api_key() {
        let config: serde_json::Value = serde_json::json!({
            "apiType": "anthropic_messages",
            "base_url": "https://api.anthropic.com",
            "api_key": "the-key",
        });
        let endpoint: ProviderConfig = serde_json::from_value(config).expect("config parses");
        assert_eq!(endpoint.auth_style, AuthStyle::XApiKey);
    }

    #[test]
    fn an_auth_header_of_bearer_in_config_means_bearer() {
        let config: serde_json::Value = serde_json::json!({
            "apiType": "anthropic_messages",
            "base_url": "https://gateway.example.com",
            "api_key": "the-key",
            "authHeader": "bearer",
        });
        let endpoint: ProviderConfig = serde_json::from_value(config).expect("config parses");
        assert_eq!(endpoint.auth_style, AuthStyle::Bearer);
    }
}
