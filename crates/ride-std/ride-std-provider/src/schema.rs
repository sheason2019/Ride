//! Declarative configuration schema and apply handler for `config.json["providers"]`.

use crate::config::{ProvidersConfig, save_config};
use crate::control;
use crate::ride::kernel::bus::Delivery;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const SCHEMA_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/chat#ext/config-schema";
pub(crate) const APPLY_SELF_CHANNEL: &str =
    "ghcr.io/sheason2019/ride-api/chat#ext/config-apply/@self";

fn model_fields_schema() -> Value {
    json!({
        "kind": "named_map",
        "item_label": "Model",
        "item_label_i18n": { "zh": "模型" },
        "key_label": "Model name",
        "key_label_i18n": { "zh": "模型名称" },
        "key_placeholder": "e.g. gpt-5.4, claude-sonnet-4-5",
        "key_placeholder_i18n": { "zh": "例如 gpt-5.4、claude-sonnet-4-5" },
        "summary_fields": ["id"],
        "fields": [
            {
                "key": "id",
                "label": "Upstream model ID",
                "label_i18n": { "zh": "上游模型 ID" },
                "schema": {
                    "kind": "string",
                    "placeholder": "Defaults to model name",
                    "placeholder_i18n": { "zh": "默认与模型名称相同" },
                    "empty_as_null": true
                }
            },
            {
                "key": "context_length",
                "label": "Context window",
                "label_i18n": { "zh": "上下文窗口" },
                "schema": {
                    "kind": "integer",
                    "min": 1,
                    "placeholder": "128000"
                }
            },
            {
                "key": "max_output_tokens",
                "label": "Max output tokens",
                "label_i18n": { "zh": "最大输出 token" },
                "schema": {
                    "kind": "integer",
                    "min": 1,
                    "placeholder": "8192"
                }
            },
            {
                "key": "input",
                "label": "Modalities",
                "label_i18n": { "zh": "输入模态" },
                "schema": {
                    "kind": "multi_select",
                    "options": [
                        { "value": "text", "label": "Text", "label_i18n": { "zh": "文本" } },
                        { "value": "image", "label": "Image", "label_i18n": { "zh": "图片" } }
                    ]
                }
            },
            {
                "key": "effort",
                "label": "Reasoning efforts",
                "label_i18n": { "zh": "推理强度" },
                "schema": {
                    "kind": "multi_select",
                    "options": [
                        { "value": "low", "label": "Low" },
                        { "value": "medium", "label": "Medium" },
                        { "value": "high", "label": "High" },
                        { "value": "xhigh", "label": "XHigh" },
                        { "value": "max", "label": "Max" }
                    ]
                }
            }
        ]
    })
}

pub(crate) fn providers_schema_json(current: &Value) -> Value {
    let models_schema = model_fields_schema();
    json!({
        "section": "providers",
        "title": "Models & Providers",
        "title_i18n": { "zh": "模型与供应商" },
        "description": "Configure LLM API endpoints, authentication, and exposed models.",
        "description_i18n": { "zh": "配置大模型 API 端点、鉴权方式与可用模型。" },
        "icon": "bot",
        "order": 10,
        "root": {
            "kind": "named_map",
            "item_label": "Provider",
            "item_label_i18n": { "zh": "供应商" },
            "key_label": "Provider name",
            "key_label_i18n": { "zh": "供应商名称" },
            "key_placeholder": "e.g. openai, anthropic",
            "key_placeholder_i18n": { "zh": "例如 openai、anthropic" },
            "summary_fields": ["apiType", "base_url"],
            "fields": [
                {
                    "key": "apiType",
                    "label": "Protocol",
                    "label_i18n": { "zh": "协议" },
                    "required": true,
                    "schema": {
                        "kind": "select",
                        "default": "openai_chat_complete",
                        "options": [
                            { "value": "openai_chat_complete", "label": "OpenAI Chat Completions" },
                            { "value": "openai_responses", "label": "OpenAI Responses" },
                            { "value": "anthropic_messages", "label": "Anthropic Messages" }
                        ]
                    }
                },
                {
                    "key": "authHeader",
                    "label": "Auth header",
                    "label_i18n": { "zh": "鉴权头" },
                    "schema": {
                        "kind": "select",
                        "default": "",
                        "options": [
                            { "value": "", "label": "Default", "label_i18n": { "zh": "默认" } },
                            { "value": "bearer", "label": "Bearer" },
                            { "value": "x_api_key", "label": "x-api-key" }
                        ]
                    }
                },
                {
                    "key": "base_url",
                    "label": "Base URL",
                    "label_i18n": { "zh": "接口地址" },
                    "required": true,
                    "schema": {
                        "kind": "string",
                        "placeholder": "https://api.openai.com/v1"
                    }
                },
                {
                    "key": "api_key",
                    "label": "API key",
                    "label_i18n": { "zh": "API 密钥" },
                    "schema": {
                        "kind": "secret",
                        "placeholder": "sk-..."
                    }
                },
                {
                    "key": "models",
                    "label": "Models",
                    "label_i18n": { "zh": "模型列表" },
                    "schema": models_schema
                }
            ]
        },
        "value": current,
    })
}

fn parse_providers_value(value: Value) -> Result<ProvidersConfig, Vec<String>> {
    if value.is_null() {
        return Ok(ProvidersConfig::default());
    }
    if !value.is_object() {
        return Err(vec!["providers config must be a JSON object".into()]);
    }
    let providers: BTreeMap<String, Value> =
        serde_json::from_value(value).map_err(|err| vec![err.to_string()])?;
    let cfg = ProvidersConfig { providers };
    let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
    if issues.is_empty() {
        Ok(cfg)
    } else {
        Err(issues)
    }
}

pub(crate) fn handle_schema() -> Result<Vec<u8>, String> {
    let current = control::current_providers_value()?;
    serde_json::to_vec(&providers_schema_json(&current)).map_err(|err| err.to_string())
}

#[derive(Deserialize)]
struct ApplyRequest {
    op: String,
    value: Value,
}

pub(crate) async fn handle_apply(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ApplyRequest = serde_json::from_slice(&d.payload())
        .map_err(|err| format!("invalid apply payload: {err}"))?;
    let reply = match req.op.as_str() {
        "validate" => match parse_providers_value(req.value) {
            Ok(_) => json!({ "ok": true, "issues": [] }),
            Err(issues) => json!({ "ok": false, "issues": issues }),
        },
        "save" => match parse_providers_value(req.value) {
            Err(issues) => json!({ "ok": false, "issues": issues }),
            Ok(cfg) => {
                save_config(&cfg).await?;
                let saved = json!(cfg.providers);
                control::reload_config(cfg).await?;
                json!({ "ok": true, "issues": [], "value": saved })
            }
        },
        other => return Err(format!("unsupported config-apply op `{other}`")),
    };
    serde_json::to_vec(&reply).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_describes_providers_and_nested_models() {
        let schema = providers_schema_json(&json!({}));
        assert_eq!(schema["section"], "providers");
        assert_eq!(schema["root"]["kind"], "named_map");
        let fields = schema["root"]["fields"].as_array().unwrap();
        assert!(fields.iter().any(|f| f["key"] == "apiType"));
        assert!(
            fields
                .iter()
                .any(|f| f["key"] == "api_key" && f["schema"]["kind"] == "secret")
        );
        let models = fields.iter().find(|f| f["key"] == "models").unwrap();
        assert_eq!(models["schema"]["kind"], "named_map");
    }

    #[test]
    fn parse_providers_reports_empty_url_invalid_api_type_and_duplicate_models() {
        let bad = json!({
            "alpha": { "apiType": "bogus", "base_url": "https://a.example", "models": { "m1": {} } },
            "beta": { "apiType": "openai_responses", "base_url": "", "models": { "m1": {} } }
        });
        let issues = parse_providers_value(bad).unwrap_err();
        assert!(issues.iter().any(|s| s.contains("unknown apiType")));
        assert!(issues.iter().any(|s| s.contains("empty base_url")));
        assert!(issues.iter().any(|s| s.contains("duplicate model name")));

        let ok = json!({
            "openai": {
                "apiType": "openai_responses",
                "authHeader": "",
                "base_url": "https://api.openai.com/v1",
                "models": {
                    "gpt-5": {
                        "context_length": 128000,
                        "max_output_tokens": 8192,
                        "input": ["text", "image"],
                        "effort": ["low", "high"]
                    }
                }
            }
        });
        assert!(parse_providers_value(ok).is_ok());
    }

    #[test]
    fn parse_providers_rejects_invalid_model_numbers_and_enums() {
        let bad_cases = vec![
            (
                json!({ "p": { "apiType": "openai_responses", "base_url": "https://a.example", "models": [] } }),
                "models must be a JSON object",
            ),
            (
                json!({ "p": { "apiType": "openai_responses", "base_url": "https://a.example", "models": { "m": { "context_length": 0 } } } }),
                "context_length",
            ),
            (
                json!({ "p": { "apiType": "openai_responses", "base_url": "https://a.example", "models": { "m": { "context_length": "1.5" } } } }),
                "context_length",
            ),
            (
                json!({ "p": { "apiType": "openai_responses", "base_url": "https://a.example", "models": { "m": { "max_output_tokens": -1 } } } }),
                "max_output_tokens",
            ),
            (
                json!({ "p": { "apiType": "openai_responses", "base_url": "https://a.example", "models": { "m": { "effort": ["turbo"] } } } }),
                "invalid `effort` value `turbo`",
            ),
            (
                json!({ "p": { "apiType": "openai_responses", "base_url": "https://a.example", "models": { "m": { "input": ["audio"] } } } }),
                "invalid `input` value `audio`",
            ),
        ];
        for (payload, expected) in bad_cases {
            let issues = parse_providers_value(payload).unwrap_err();
            assert!(
                issues.iter().any(|s| s.contains(expected)),
                "expected `{expected}` in {issues:?}"
            );
        }
    }
}
