//! Official Coding Plan provider integrations (Zhipu, Kimi, MiniMax).
//!
//! Each official integration persists only `{ "integration": "<id>", "api_key": "..." }`
//! inside `config.json["providers"]` under any user-chosen provider name. Its wire
//! protocol, endpoint URL, and curated model catalog are resolved at runtime from
//! this module, and read/save responses never emit plaintext secrets.

use crate::ride::std_provider::provider::IntegrationDescriptor;
use crate::ride::std_provider::types::{ApiType, AuthStyle, Effort, ProviderConfig};
use serde_json::Value;

#[derive(Debug, Clone, Copy)]
pub(crate) struct IntegrationModelSpec {
    pub id: &'static str,
    pub context_length: Option<u32>,
    pub max_output_tokens: u32,
    pub efforts: &'static [Effort],
    pub vision: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct IntegrationSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub api_type: ApiType,
    pub base_url: &'static str,
    pub auth_style: AuthStyle,
    pub models: &'static [IntegrationModelSpec],
}

impl IntegrationSpec {
    pub(crate) fn endpoint(&self, api_key: &str) -> ProviderConfig {
        ProviderConfig {
            api_type: self.api_type,
            base_url: self.base_url.to_string(),
            api_key: api_key.to_string(),
            auth_style: self.auth_style,
        }
    }

    pub(crate) fn exposed_name(provider_name: &str, model: &IntegrationModelSpec) -> String {
        format!("{provider_name}/{}", model.id)
    }
}

const KIMI_EFFORTS: &[Effort] = &[Effort::Low, Effort::High, Effort::Max];
const MINIMAX_EFFORTS: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

const ZHIPU_MODELS: &[IntegrationModelSpec] = &[
    IntegrationModelSpec {
        id: "glm-5.4",
        context_length: Some(1_048_576),
        max_output_tokens: 131_072,
        efforts: &[],
        vision: true,
    },
    IntegrationModelSpec {
        id: "glm-5.3-flash",
        context_length: Some(1_048_576),
        max_output_tokens: 131_072,
        efforts: &[],
        vision: true,
    },
    IntegrationModelSpec {
        id: "glm-5.2",
        context_length: Some(1_000_000),
        max_output_tokens: 131_072,
        efforts: &[],
        vision: false,
    },
];

const KIMI_MODELS: &[IntegrationModelSpec] = &[
    IntegrationModelSpec {
        id: "k3.2-flash",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "k3.1-pro",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "k3.1-pro-highspeed",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "kimi-for-coding",
        context_length: Some(1_048_576),
        max_output_tokens: 65_536,
        efforts: KIMI_EFFORTS,
        vision: true,
    },
];

const MINIMAX_MODELS: &[IntegrationModelSpec] = &[
    IntegrationModelSpec {
        id: "MiniMax-M4",
        context_length: Some(1_000_000),
        max_output_tokens: 131_072,
        efforts: MINIMAX_EFFORTS,
        vision: true,
    },
    IntegrationModelSpec {
        id: "MiniMax-M3.1-Flash",
        context_length: Some(1_000_000),
        max_output_tokens: 131_072,
        efforts: MINIMAX_EFFORTS,
        vision: true,
    },
];

pub(crate) const OFFICIAL_INTEGRATIONS: &[IntegrationSpec] = &[
    IntegrationSpec {
        id: "zhipu",
        name: "Zhipu (GLM Coding Plan)",
        api_type: ApiType::AnthropicMessages,
        base_url: "https://open.bigmodel.cn/api/anthropic",
        auth_style: AuthStyle::Bearer,
        models: ZHIPU_MODELS,
    },
    IntegrationSpec {
        id: "kimi",
        name: "Kimi (Kimi Code)",
        api_type: ApiType::AnthropicMessages,
        base_url: "https://api.kimi.com/coding",
        auth_style: AuthStyle::Bearer,
        models: KIMI_MODELS,
    },
    IntegrationSpec {
        id: "minimax",
        name: "MiniMax (M Plan)",
        api_type: ApiType::AnthropicMessages,
        base_url: "https://api.minimax.cn/anthropic",
        auth_style: AuthStyle::Bearer,
        models: MINIMAX_MODELS,
    },
];

pub(crate) fn find(id: &str) -> Option<&'static IntegrationSpec> {
    OFFICIAL_INTEGRATIONS.iter().find(|spec| spec.id == id)
}

pub(crate) fn descriptors() -> Vec<IntegrationDescriptor> {
    OFFICIAL_INTEGRATIONS
        .iter()
        .map(|spec| IntegrationDescriptor {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
        })
        .collect()
}

pub(crate) fn entry_integration_id(provider: &Value) -> Option<&str> {
    provider.get("integration").and_then(Value::as_str)
}

/// Produces a redacted key hint without ever exposing the full secret.
pub(crate) fn mask_secret(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return Some("••••".to_string());
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("{prefix}...{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_secret_redacts_short_and_long_keys() {
        assert_eq!(mask_secret(""), None);
        assert_eq!(mask_secret("   "), None);
        assert_eq!(mask_secret("12345678"), Some("••••".into()));
        assert_eq!(
            mask_secret("sk-cp-1234567890abcd"),
            Some("sk-...abcd".into())
        );
    }

    #[test]
    fn descriptors_expose_all_official_integrations() {
        let list = descriptors();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "zhipu");
        assert_eq!(list[1].id, "kimi");
        assert_eq!(list[2].id, "minimax");
        assert_eq!(
            IntegrationSpec::exposed_name("zhipu-work", &ZHIPU_MODELS[0]),
            "zhipu-work/glm-5.4"
        );
    }
}
