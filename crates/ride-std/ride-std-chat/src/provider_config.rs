//! Provider configuration adapter inside `ride-std-chat`: consumes the strongly
//! typed `ghcr.io/sheason2019/ride-std-provider#providers` bus channel and owns
//! the unified UI form schema projection for both official integration
//! providers and custom providers.
//!
//! `ride-std-provider` never exposes plaintext secrets or UI config schemas;
//! all secret fields projected here are strictly write-only with redacted hints.

use crate::config_schema::{ConfigNode, ModuleConfigContribution, ModuleConfigEntry};
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::ride::std_provider::provider::{
    IntegrationDescriptor, ProviderInput, ProviderModelSpec, ProviderView, ProvidersApplyResponse,
    ProvidersRequest, ProvidersResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const PROVIDER_MODULE_ID: &str = "ghcr.io/sheason2019/ride-std-provider";
const PROVIDER_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-provider#providers";
const REQUEST_TIMEOUT_MS: u64 = 15_000;
const CUSTOM_PROVIDER_OPTION: &str = "custom";

async fn provider_request<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
    req: &Req,
) -> Result<Resp, String> {
    let payload = serde_json::to_vec(req).map_err(|err| err.to_string())?;
    let raw = bus::request(
        PROVIDER_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: Some(REQUEST_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|err| format!("invalid provider response: {err}"))
}

pub async fn fetch_providers_module() -> Result<ModuleConfigEntry, String> {
    let resp: ProvidersResponse = provider_request(&ProvidersRequest::Get).await?;
    Ok(providers_config_entry(&resp.integrations, &resp.providers))
}

pub async fn apply_providers(op: &str, value: Value) -> Result<Value, String> {
    let inputs = match provider_inputs_from_value(value) {
        Ok(inputs) => inputs,
        Err(issues) => return Ok(json!({ "ok": false, "issues": issues })),
    };
    let req = match op {
        "validate" => ProvidersRequest::Validate(inputs),
        "save" => ProvidersRequest::Save(inputs),
        other => return Err(format!("unsupported provider apply op `{other}`")),
    };
    let resp: ProvidersApplyResponse = provider_request(&req).await?;
    let mut out = json!({
        "ok": resp.ok,
        "issues": resp.issues,
    });
    if op == "save" && resp.ok {
        out["value"] = providers_value_from_views(&resp.providers);
    }
    Ok(out)
}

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

pub fn providers_config_entry(
    integrations: &[IntegrationDescriptor],
    views: &[ProviderView],
) -> ModuleConfigEntry {
    let models_schema = model_fields_schema();
    let custom_only = json!({
        "field": "integration",
        "equals": CUSTOM_PROVIDER_OPTION,
    });
    let mut vendor_options: Vec<Value> = integrations
        .iter()
        .map(|spec| {
            json!({
                "value": spec.id,
                "label": spec.name,
            })
        })
        .collect();
    vendor_options.push(json!({
        "value": CUSTOM_PROVIDER_OPTION,
        "label": "Custom",
        "label_i18n": { "zh": "自定义" },
    }));
    let default_vendor = integrations
        .first()
        .map_or(CUSTOM_PROVIDER_OPTION, |spec| spec.id.as_str());

    let root: ConfigNode = serde_json::from_value(json!({
        "kind": "named_map",
        "item_label": "Provider",
        "item_label_i18n": { "zh": "供应商" },
        "key_label": "Provider name",
        "key_label_i18n": { "zh": "供应商名称" },
        "key_placeholder": "e.g. openai, anthropic, zhipu",
        "key_placeholder_i18n": { "zh": "例如 openai、anthropic、zhipu" },
        "summary_fields": ["integration", "apiType", "base_url"],
        "fields": [
            {
                "key": "integration",
                "label": "Provider",
                "label_i18n": { "zh": "提供商" },
                "required": true,
                "schema": {
                    "kind": "select",
                    "default": default_vendor,
                    "options": vendor_options
                }
            },
            {
                "key": "apiType",
                "label": "Protocol",
                "label_i18n": { "zh": "协议" },
                "required": true,
                "visible_when": custom_only,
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
                "visible_when": custom_only,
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
                "visible_when": custom_only,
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
                "visible_when": custom_only,
                "schema": models_schema
            }
        ]
    }))
    .expect("valid providers schema");

    ModuleConfigEntry {
        module_id: PROVIDER_MODULE_ID.to_string(),
        contribution: ModuleConfigContribution {
            section: "providers".to_string(),
            title: "Model Providers".to_string(),
            title_i18n: BTreeMap::from([("zh".to_string(), "模型供应商".to_string())]),
            description: Some(
                "Configure LLM API providers, official integrations, write-only credentials, and models."
                    .to_string(),
            ),
            description_i18n: BTreeMap::from([(
                "zh".to_string(),
                "配置大模型供应商、官方集成、只写密钥与可用模型。".to_string(),
            )]),
            icon: Some("bot".to_string()),
            order: 10,
            root,
            value: providers_value_from_views(views),
        },
    }
}

/// Projects redacted `ProviderView` entries into the form value map.
/// Plaintext `api_key` is intentionally absent; only write-only status metadata
/// (`api_key_configured` and `api_key_hint`) is emitted.
pub fn providers_value_from_views(views: &[ProviderView]) -> Value {
    let mut root = Map::new();
    for view in views {
        let mut obj = Map::new();
        if let Some(int_id) = view.integration.as_deref().filter(|s| !s.is_empty()) {
            obj.insert("integration".into(), Value::String(int_id.to_string()));
        } else {
            obj.insert(
                "integration".into(),
                Value::String(CUSTOM_PROVIDER_OPTION.to_string()),
            );
            if let Some(api_type) = view.api_type.as_deref() {
                obj.insert("apiType".into(), Value::String(api_type.to_string()));
            }
            if let Some(auth) = view.auth_header.as_deref().filter(|s| !s.is_empty()) {
                obj.insert("authHeader".into(), Value::String(auth.to_string()));
            }
            if let Some(base_url) = view.base_url.as_deref() {
                obj.insert("base_url".into(), Value::String(base_url.to_string()));
            }
            if !view.models.is_empty() {
                let mut models = Map::new();
                for (model_name, spec) in &view.models {
                    let mut m = Map::new();
                    if let Some(id) = spec.id.as_deref().filter(|s| !s.is_empty()) {
                        m.insert("id".into(), Value::String(id.to_string()));
                    }
                    if let Some(ctx) = spec.context_length {
                        m.insert("context_length".into(), json!(ctx));
                    }
                    if let Some(max_out) = spec.max_output_tokens {
                        m.insert("max_output_tokens".into(), json!(max_out));
                    }
                    if !spec.input.is_empty() {
                        m.insert("input".into(), json!(spec.input));
                    }
                    if !spec.effort.is_empty() {
                        m.insert("effort".into(), json!(spec.effort));
                    }
                    models.insert(model_name.clone(), Value::Object(m));
                }
                obj.insert("models".into(), Value::Object(models));
            }
        }
        if view.api_key_configured {
            obj.insert("api_key_configured".into(), Value::Bool(true));
        }
        if let Some(hint) = view.api_key_hint.as_deref().filter(|s| !s.is_empty()) {
            obj.insert("api_key_hint".into(), Value::String(hint.to_string()));
        }
        root.insert(view.name.clone(), Value::Object(obj));
    }
    Value::Object(root)
}

pub fn provider_inputs_from_value(value: Value) -> Result<Vec<ProviderInput>, Vec<String>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(map) = value.as_object() else {
        return Err(vec!["providers config must be a JSON object".into()]);
    };
    let mut issues = Vec::new();
    let mut inputs = Vec::with_capacity(map.len());
    for (name, raw_provider) in map {
        let Some(obj) = raw_provider.as_object() else {
            issues.push(format!("provider `{name}` must be a JSON object"));
            continue;
        };
        let integration = parse_optional_string(name, "integration", obj, &mut issues)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != CUSTOM_PROVIDER_OPTION);
        let api_key = parse_optional_string(name, "api_key", obj, &mut issues)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clear_api_key = match obj.get("clear_api_key") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag && api_key.is_none(),
            Some(_) => {
                issues.push(format!(
                    "provider `{name}`: `clear_api_key` must be a boolean"
                ));
                false
            }
        };

        if let Some(int_id) = integration {
            inputs.push(ProviderInput {
                name: name.clone(),
                integration: Some(int_id),
                api_type: None,
                auth_header: None,
                base_url: None,
                api_key,
                clear_api_key,
                models: BTreeMap::new(),
            });
            continue;
        }

        let api_type = parse_optional_string(name, "apiType", obj, &mut issues);
        let auth_header =
            parse_optional_string(name, "authHeader", obj, &mut issues).filter(|s| !s.is_empty());
        let base_url = parse_optional_string(name, "base_url", obj, &mut issues);

        let mut models = BTreeMap::new();
        match obj.get("models") {
            None | Some(Value::Null) => {}
            Some(Value::Object(raw_models)) => {
                for (model_name, raw_model) in raw_models {
                    let Some(m_obj) = raw_model.as_object() else {
                        issues.push(format!(
                            "provider `{name}` model `{model_name}`: entry must be a JSON object"
                        ));
                        continue;
                    };
                    let id = match m_obj.get("id") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) if s.trim().is_empty() => None,
                        Some(Value::String(s)) => Some(s.clone()),
                        Some(_) => {
                            issues.push(format!(
                                "provider `{name}` model `{model_name}`: `id` must be a string"
                            ));
                            None
                        }
                    };
                    let context_length =
                        parse_positive_u32(name, model_name, "context_length", m_obj, &mut issues);
                    let max_output_tokens = parse_positive_u32(
                        name,
                        model_name,
                        "max_output_tokens",
                        m_obj,
                        &mut issues,
                    );
                    let input = parse_string_vec(name, model_name, "input", m_obj, &mut issues);
                    let effort = parse_string_vec(name, model_name, "effort", m_obj, &mut issues);
                    models.insert(
                        model_name.clone(),
                        ProviderModelSpec {
                            id,
                            context_length,
                            max_output_tokens,
                            input,
                            effort,
                        },
                    );
                }
            }
            Some(_) => {
                issues.push(format!("provider `{name}`: models must be a JSON object"));
            }
        }

        inputs.push(ProviderInput {
            name: name.clone(),
            integration: None,
            api_type,
            auth_header,
            base_url,
            api_key,
            clear_api_key,
            models,
        });
    }
    if issues.is_empty() {
        Ok(inputs)
    } else {
        Err(issues)
    }
}

fn parse_optional_string(
    provider: &str,
    key: &str,
    obj: &Map<String, Value>,
    issues: &mut Vec<String>,
) -> Option<String> {
    match obj.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            issues.push(format!("provider `{provider}`: `{key}` must be a string"));
            None
        }
    }
}

fn parse_positive_u32(
    provider: &str,
    model: &str,
    key: &str,
    obj: &Map<String, Value>,
    issues: &mut Vec<String>,
) -> Option<u32> {
    let val = obj.get(key)?;
    if val.is_null() {
        return None;
    }
    if let Some(n) = val
        .as_u64()
        .and_then(|n| (n >= 1).then(|| u32::try_from(n).ok()).flatten())
    {
        return Some(n);
    }
    issues.push(format!(
        "provider `{provider}` model `{model}`: `{key}` must be an integer between 1 and {}",
        u32::MAX
    ));
    None
}

fn parse_string_vec(
    provider: &str,
    model: &str,
    key: &str,
    obj: &Map<String, Value>,
    issues: &mut Vec<String>,
) -> Vec<String> {
    let Some(val) = obj.get(key) else {
        return Vec::new();
    };
    if val.is_null() {
        return Vec::new();
    }
    let Some(arr) = val.as_array() else {
        issues.push(format!(
            "provider `{provider}` model `{model}`: `{key}` must be an array of strings"
        ));
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        match item.as_str() {
            Some(s) => out.push(s.to_string()),
            None => issues.push(format!(
                "provider `{provider}` model `{model}`: `{key}` items must be strings"
            )),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_unified_providers_schema_with_vendor_select_and_custom_protocol_gate() {
        let integrations = vec![
            IntegrationDescriptor {
                id: "zhipu".into(),
                name: "Zhipu (GLM Coding Plan)".into(),
            },
            IntegrationDescriptor {
                id: "kimi".into(),
                name: "Kimi (Kimi Code)".into(),
            },
        ];
        let views = vec![
            ProviderView {
                name: "openai".into(),
                integration: None,
                api_type: Some("openai_responses".into()),
                auth_header: Some("bearer".into()),
                base_url: Some("https://api.openai.com/v1".into()),
                api_key_configured: true,
                api_key_hint: Some("sk-...9999".into()),
                models: BTreeMap::from([(
                    "gpt-5".into(),
                    ProviderModelSpec {
                        id: None,
                        context_length: Some(128_000),
                        max_output_tokens: Some(8192),
                        input: vec!["text".into(), "image".into()],
                        effort: vec!["low".into(), "high".into()],
                    },
                )]),
            },
            ProviderView {
                name: "zhipu-work".into(),
                integration: Some("zhipu".into()),
                api_type: None,
                auth_header: None,
                base_url: None,
                api_key_configured: true,
                api_key_hint: Some("sk-...8888".into()),
                models: BTreeMap::new(),
            },
        ];

        let entry = providers_config_entry(&integrations, &views);
        assert_eq!(entry.module_id, PROVIDER_MODULE_ID);
        assert_eq!(entry.contribution.section, "providers");
        assert_eq!(entry.contribution.title, "Model Providers");
        assert_eq!(
            entry.contribution.title_i18n.get("zh").map(String::as_str),
            Some("模型供应商")
        );

        let ConfigNode::NamedMap { fields, .. } = &entry.contribution.root else {
            panic!("expected named_map root");
        };
        let vendor_field = fields.iter().find(|f| f.key == "integration").unwrap();
        let ConfigNode::Select {
            default, options, ..
        } = &vendor_field.schema
        else {
            panic!("expected select integration field");
        };
        assert_eq!(default.as_deref(), Some("zhipu"));
        let vendor_values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
        assert_eq!(vendor_values, vec!["zhipu", "kimi", "custom"]);

        let protocol_field = fields.iter().find(|f| f.key == "apiType").unwrap();
        assert_eq!(
            protocol_field
                .visible_when
                .as_ref()
                .map(|v| (v.field.as_str(), v.equals.as_str())),
            Some(("integration", Some("custom")))
        );
        let ConfigNode::Select {
            options: protocol_options,
            ..
        } = &protocol_field.schema
        else {
            panic!("expected select protocol field");
        };
        let protocol_values: Vec<&str> =
            protocol_options.iter().map(|o| o.value.as_str()).collect();
        assert_eq!(
            protocol_values,
            vec![
                "openai_chat_complete",
                "openai_responses",
                "anthropic_messages",
            ]
        );

        let openai = &entry.contribution.value["openai"];
        assert_eq!(openai["integration"], "custom");
        assert_eq!(openai["apiType"], "openai_responses");
        assert!(openai.get("api_key").is_none());
        assert_eq!(openai["api_key_configured"], true);
        assert_eq!(openai["api_key_hint"], "sk-...9999");

        let zhipu = &entry.contribution.value["zhipu-work"];
        assert_eq!(zhipu["integration"], "zhipu");
        assert!(zhipu.get("apiType").is_none());
        assert!(zhipu.get("base_url").is_none());
        assert!(zhipu.get("api_key").is_none());
        assert_eq!(zhipu["api_key_configured"], true);
        assert_eq!(zhipu["api_key_hint"], "sk-...8888");
    }

    #[test]
    fn converts_form_json_to_provider_inputs_for_custom_and_integration() {
        let ok = json!({
            "openai": {
                "integration": "custom",
                "apiType": "openai_responses",
                "base_url": "https://api.openai.com/v1",
                "clear_api_key": true,
                "models": {
                    "gpt-5": { "context_length": 128000 }
                }
            },
            "my-zhipu": {
                "integration": "zhipu",
                "api_key": "  sk-zhipu-123  "
            }
        });
        let inputs = provider_inputs_from_value(ok).unwrap();
        assert_eq!(inputs.len(), 2);
        let openai = inputs.iter().find(|p| p.name == "openai").unwrap();
        assert_eq!(openai.integration, None);
        assert_eq!(openai.api_type.as_deref(), Some("openai_responses"));
        assert!(openai.clear_api_key);
        assert_eq!(openai.api_key, None);
        assert_eq!(openai.models["gpt-5"].context_length, Some(128_000));

        let zhipu = inputs.iter().find(|p| p.name == "my-zhipu").unwrap();
        assert_eq!(zhipu.integration.as_deref(), Some("zhipu"));
        assert_eq!(zhipu.api_type, None);
        assert_eq!(zhipu.base_url, None);
        assert_eq!(zhipu.api_key.as_deref(), Some("sk-zhipu-123"));

        let bad = json!({
            "p": {
                "integration": "custom",
                "apiType": 123,
                "authHeader": true,
                "base_url": 456,
                "api_key": 789,
                "clear_api_key": "true",
                "models": { "m": { "context_length": 0, "max_output_tokens": "1.5" } }
            }
        });
        let issues = provider_inputs_from_value(bad).unwrap_err();
        assert!(
            issues
                .iter()
                .any(|s| s.contains("`apiType` must be a string"))
        );
        assert!(
            issues
                .iter()
                .any(|s| s.contains("`authHeader` must be a string"))
        );
        assert!(
            issues
                .iter()
                .any(|s| s.contains("`base_url` must be a string"))
        );
        assert!(
            issues
                .iter()
                .any(|s| s.contains("`api_key` must be a string"))
        );
        assert!(
            issues
                .iter()
                .any(|s| s.contains("`clear_api_key` must be a boolean"))
        );
        assert!(issues.iter().any(|s| s.contains("context_length")));
        assert!(issues.iter().any(|s| s.contains("max_output_tokens")));
    }
}
