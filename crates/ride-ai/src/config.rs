//! What the caller configures: the endpoint a client talks to, and the model it
//! asks that endpoint for.

use serde::{Deserialize, Serialize};

/// The wire protocol an endpoint speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiType {
    #[serde(rename = "openai_chat_complete")]
    OpenAiChatComplete,
    /// OpenAI responses, for reasoning models: a reply's reasoning comes back
    /// encrypted and is sent back with the conversation.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

impl ApiType {
    /// Every wire protocol, in the order a form offers them.
    pub const ALL: [Self; 3] = [
        Self::OpenAiChatComplete,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
    ];

    /// The protocol's own name, as config stores it.
    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAiChatComplete => "openai_chat_complete",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }
}

impl Default for ApiType {
    fn default() -> Self {
        Self::OpenAiChatComplete
    }
}

/// One endpoint, as the user writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(rename = "apiType")]
    pub api_type: ApiType,
    pub base_url: String,
    pub api_key: String,
    /// How the endpoint reads the API key: `x-api-key`, like the official
    /// Anthropic API, or `Authorization: Bearer`, like gateways that only
    /// accept the latter. Absent from config means `x-api-key`.
    #[serde(
        rename = "authHeader",
        default,
        skip_serializing_if = "AuthStyle::is_default"
    )]
    pub auth_style: AuthStyle,
}

/// The header an endpoint reads its API key off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthStyle {
    #[default]
    #[serde(rename = "x_api_key")]
    XApiKey,
    #[serde(rename = "bearer")]
    Bearer,
}

impl AuthStyle {
    /// Whether serializing this style adds nothing to config.
    pub fn is_default(&self) -> bool {
        *self == Self::XApiKey
    }
}

/// How much work a model is asked to put into thinking before it answers.
/// Endpoints name the same ladder differently; each protocol maps these onto
/// its own field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl Effort {
    /// Every level, lowest first.
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    /// The level `name` spells, as config and agent rows store it.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::XHigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// One model an endpoint serves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// The name the endpoint knows the model by.
    pub id: String,
    pub max_output_tokens: u32,
    /// The effort the endpoint is asked for; none leaves the model's own
    /// default in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint() -> serde_json::Value {
        serde_json::json!({
            "apiType": "anthropic_messages",
            "base_url": "https://api.anthropic.com",
            "api_key": "the-key",
        })
    }

    #[test]
    fn a_provider_without_an_auth_header_parses() {
        let provider: ProviderConfig = serde_json::from_value(endpoint()).expect("config parses");
        assert_eq!(provider.auth_style, AuthStyle::XApiKey);
    }

    #[test]
    fn an_auth_header_parses() {
        let mut config = endpoint();
        config["authHeader"] = "bearer".into();
        let provider: ProviderConfig = serde_json::from_value(config).expect("config parses");
        assert_eq!(provider.auth_style, AuthStyle::Bearer);
    }

    #[test]
    fn the_default_auth_header_stays_out_of_config() {
        let provider = ProviderConfig {
            api_type: ApiType::AnthropicMessages,
            base_url: "https://api.anthropic.com".into(),
            api_key: "the-key".into(),
            auth_style: AuthStyle::XApiKey,
        };
        let written = serde_json::to_value(&provider).expect("config writes");
        assert_eq!(written["authHeader"], serde_json::Value::Null);

        let mut provider = provider;
        provider.auth_style = AuthStyle::Bearer;
        let written = serde_json::to_value(&provider).expect("config writes");
        assert_eq!(written["authHeader"], "bearer");
    }
}
