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
    prompts: &[Prompt],
    tools: &[Tool],
) -> BoxStream<'static, Result<PromptDelta, ProviderError>> {
    sse::<Event>(request(http, endpoint, model, prompts, tools))
}

/// The request that asks `endpoint` for `model`'s reply to `prompts` under
/// `tools`. The API key rides the header the endpoint reads it off: the
/// official API takes `x-api-key`, bearer gateways take `Authorization`.
/// Every request names its session: gateways route by it
/// (`x-opencode-session`, `x-session-id` — one stable value each), and the
/// official APIs ignore a session they do not know, so one header serves
/// them all.
fn request(
    http: &reqwest::Client,
    endpoint: &ProviderConfig,
    model: &ModelConfig,
    prompts: &[Prompt],
    tools: &[Tool],
) -> reqwest::RequestBuilder {
    let request = http
        .post(format!("{}/v1/messages", endpoint.base_url))
        .header("anthropic-version", "2023-06-01")
        .header("x-session-id", "ride")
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
        request(&http, &endpoint(auth_style), &model, &[], &[])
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
