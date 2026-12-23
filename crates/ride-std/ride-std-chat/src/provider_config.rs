//! Provider configuration adapter inside `ride-std-chat`: consumes the strongly
//! typed `ghcr.io/sheason2019/ride-api/provider#{integrations,providers}` bus
//! channels and owns the UI form schema projection for custom providers.
//!
//! `ride-std-provider` never exposes plaintext secrets or UI config schemas;
//! all secret fields projected here are strictly write-only with redacted hints.

use crate::config_schema::{ConfigNode, ModuleConfigContribution, ModuleConfigEntry};
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::ride::std_provider::provider::{
    CustomModelSpec, CustomProviderInput, CustomProviderView, CustomProvidersApplyResponse,
    CustomProvidersRequest, CustomProvidersResponse, IntegrationAction, IntegrationEntry,
    IntegrationUpdate, IntegrationsRequest, IntegrationsResponse, IntegrationsSaveResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const PROVIDER_MODULE_ID: &str = "ghcr.io/sheason2019/ride-std-provider";
const PROVIDER_INTEGRATIONS_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#integrations";
const PROVIDER_CUSTOM_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#providers";
const REQUEST_TIMEOUT_MS: u64 = 15_000;

/// Wire request item from GUI/TUI to `chat#config` (`save_integrations`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum IntegrationUpdateWire {
    Set { id: String, api_key: String },
    Clear { id: String },
}

impl IntegrationUpdateWire {
    pub fn into_wit(self) -> IntegrationUpdate {
        match self {
            Self::Set { id, api_key } => IntegrationUpdate {
                id,
                action: IntegrationAction::Set(api_key),
            },
            Self::Clear { id } => IntegrationUpdate {
                id,
                action: IntegrationAction::Clear,
            },
        }
    }
}

#[derive(Default)]
pub struct IntegrationsTabState {
    pub entries: Vec<IntegrationEntry>,
    pub edits: BTreeMap<String, IntegrationAction>,
}

impl IntegrationsTabState {
    pub fn load(&mut self, entries: Vec<IntegrationEntry>) {
        self.entries = entries;
        self.edits.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_dirty(&self) -> bool {
        !self.edits.is_empty()
    }

    pub fn set_key(&mut self, id: &str, api_key: String) {
        let trimmed = api_key.trim();
        if !trimmed.is_empty() {
            self.edits
                .insert(id.to_string(), IntegrationAction::Set(trimmed.to_string()));
        }
    }

    pub fn clear_key(&mut self, id: &str) {
        if self.entries.iter().any(|e| e.id == id && e.configured) {
            self.edits.insert(id.to_string(), IntegrationAction::Clear);
        } else {
            self.edits.remove(id);
        }
    }

    pub fn pending_updates(&self) -> Vec<IntegrationUpdateWire> {
        self.edits
            .iter()
            .map(|(id, action)| match action {
                IntegrationAction::Set(api_key) => IntegrationUpdateWire::Set {
                    id: id.clone(),
                    api_key: api_key.clone(),
                },
                IntegrationAction::Clear => IntegrationUpdateWire::Clear { id: id.clone() },
            })
            .collect()
    }

    pub fn badge_for(&self, entry: &IntegrationEntry) -> String {
        match self.edits.get(&entry.id) {
            Some(IntegrationAction::Set(_)) => "•••••• (待保存)".to_string(),
            Some(IntegrationAction::Clear) => "(待清除)".to_string(),
            None if entry.configured => match entry.key_hint.as_deref() {
                Some(hint) => format!("已配置 ({hint})"),
                None => "已配置".to_string(),
            },
            None => "(未配置)".to_string(),
        }
    }
}

async fn provider_request<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
    channel: &str,
    req: &Req,
) -> Result<Resp, String> {
    let payload = serde_json::to_vec(req).map_err(|err| err.to_string())?;
    let raw = bus::request(
        channel.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: Some(REQUEST_TIMEOUT_MS),
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|err| format!("invalid provider response: {err}"))
}

pub async fn fetch_integrations() -> Result<Vec<IntegrationEntry>, String> {
    let resp: IntegrationsResponse =
        provider_request(PROVIDER_INTEGRATIONS_CHANNEL, &IntegrationsRequest::Get).await?;
    Ok(resp.integrations)
}

pub async fn save_integrations(
    updates: Vec<IntegrationUpdateWire>,
) -> Result<IntegrationsSaveResponse, String> {
    let wit_updates = updates
        .into_iter()
        .map(IntegrationUpdateWire::into_wit)
        .collect();
    provider_request(
        PROVIDER_INTEGRATIONS_CHANNEL,
        &IntegrationsRequest::Save(wit_updates),
    )
    .await
}

pub async fn fetch_custom_providers_module() -> Result<ModuleConfigEntry, String> {
    let resp: CustomProvidersResponse =
        provider_request(PROVIDER_CUSTOM_CHANNEL, &CustomProvidersRequest::Get).await?;
    Ok(providers_config_entry(&resp.providers))
}

pub async fn apply_custom_providers(op: &str, value: Value) -> Result<Value, String> {
    let inputs = match custom_provider_inputs_from_value(value) {
        Ok(inputs) => inputs,
        Err(issues) => return Ok(json!({ "ok": false, "issues": issues })),
    };
    let req = match op {
        "validate" => CustomProvidersRequest::Validate(inputs),
        "save" => CustomProvidersRequest::Save(inputs),
        other => return Err(format!("unsupported provider apply op `{other}`")),
    };
    let resp: CustomProvidersApplyResponse =
        provider_request(PROVIDER_CUSTOM_CHANNEL, &req).await?;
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

pub fn providers_config_entry(views: &[CustomProviderView]) -> ModuleConfigEntry {
    let models_schema = model_fields_schema();
    let root: ConfigNode = serde_json::from_value(json!({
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
    }))
    .expect("valid custom providers schema");

    ModuleConfigEntry {
        module_id: PROVIDER_MODULE_ID.to_string(),
        contribution: ModuleConfigContribution {
            section: "providers".to_string(),
            title: "Custom Providers".to_string(),
            title_i18n: BTreeMap::from([("zh".to_string(), "自定义供应商".to_string())]),
            description: Some(
                "Configure custom LLM API endpoints, write-only credentials, and models."
                    .to_string(),
            ),
            description_i18n: BTreeMap::from([(
                "zh".to_string(),
                "配置自定义大模型 API 端点、只写密钥与可用模型。".to_string(),
            )]),
            icon: Some("bot".to_string()),
            order: 10,
            root,
            value: providers_value_from_views(views),
        },
    }
}

/// Projects redacted `CustomProviderView` entries into the form value map.
/// Plaintext `api_key` is intentionally absent; only write-only status metadata
/// (`api_key_configured` and `api_key_hint`) is emitted.
pub fn providers_value_from_views(views: &[CustomProviderView]) -> Value {
    let mut root = Map::new();
    for view in views {
        let mut obj = Map::new();
        obj.insert("apiType".into(), Value::String(view.api_type.clone()));
        if let Some(auth) = view.auth_header.as_deref().filter(|s| !s.is_empty()) {
            obj.insert("authHeader".into(), Value::String(auth.to_string()));
        }
        obj.insert("base_url".into(), Value::String(view.base_url.clone()));
        if view.api_key_configured {
            obj.insert("api_key_configured".into(), Value::Bool(true));
        }
        if let Some(hint) = view.api_key_hint.as_deref().filter(|s| !s.is_empty()) {
            obj.insert("api_key_hint".into(), Value::String(hint.to_string()));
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
        root.insert(view.name.clone(), Value::Object(obj));
    }
    Value::Object(root)
}

pub fn custom_provider_inputs_from_value(
    value: Value,
) -> Result<Vec<CustomProviderInput>, Vec<String>> {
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
        let api_type = parse_optional_string(name, "apiType", obj, &mut issues).unwrap_or_default();
        let auth_header =
            parse_optional_string(name, "authHeader", obj, &mut issues).filter(|s| !s.is_empty());
        let base_url =
            parse_optional_string(name, "base_url", obj, &mut issues).unwrap_or_default();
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
                        CustomModelSpec {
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

        inputs.push(CustomProviderInput {
            name: name.clone(),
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
    fn integrations_tab_state_tracks_set_clear_and_badges_via_wit_action() {
        let mut state = IntegrationsTabState::default();
        let zhipu = IntegrationEntry {
            id: "zhipu".into(),
            name: "Zhipu (GLM Coding Plan)".into(),
            configured: true,
            key_hint: Some("sk-...9988".into()),
            models: vec![],
        };
        let kimi = IntegrationEntry {
            id: "kimi".into(),
            name: "Kimi (Kimi Code)".into(),
            configured: false,
            key_hint: None,
            models: vec![],
        };
        state.load(vec![zhipu.clone(), kimi.clone()]);
        assert!(!state.is_dirty());
        assert_eq!(state.badge_for(&zhipu), "已配置 (sk-...9988)");
        assert_eq!(state.badge_for(&kimi), "(未配置)");

        state.set_key("kimi", "  sk-kimi-1234  ".into());
        state.clear_key("zhipu");
        assert!(state.is_dirty());
        assert_eq!(
            state.edits.get("kimi"),
            Some(&IntegrationAction::Set("sk-kimi-1234".into()))
        );
        assert_eq!(state.edits.get("zhipu"), Some(&IntegrationAction::Clear));
        assert_eq!(state.badge_for(&kimi), "•••••• (待保存)");
        assert_eq!(state.badge_for(&zhipu), "(待清除)");
        assert_eq!(
            state.pending_updates(),
            vec![
                IntegrationUpdateWire::Set {
                    id: "kimi".into(),
                    api_key: "sk-kimi-1234".into(),
                },
                IntegrationUpdateWire::Clear { id: "zhipu".into() },
            ]
        );

        // Clearing an unconfigured integration removes its pending Set without emitting Clear.
        state.clear_key("kimi");
        assert_eq!(state.edits.get("kimi"), None);
    }

    #[test]
    fn projects_redacted_custom_provider_without_plaintext_secret() {
        let views = vec![CustomProviderView {
            name: "openai".into(),
            api_type: "openai_responses".into(),
            auth_header: Some("bearer".into()),
            base_url: "https://api.openai.com/v1".into(),
            api_key_configured: true,
            api_key_hint: Some("sk-...9999".into()),
            models: BTreeMap::from([(
                "gpt-5".into(),
                CustomModelSpec {
                    id: None,
                    context_length: Some(128_000),
                    max_output_tokens: Some(8192),
                    input: vec!["text".into(), "image".into()],
                    effort: vec!["low".into(), "high".into()],
                },
            )]),
        }];

        let entry = providers_config_entry(&views);
        assert_eq!(entry.module_id, PROVIDER_MODULE_ID);
        assert_eq!(entry.contribution.section, "providers");
        let openai = &entry.contribution.value["openai"];
        assert!(openai.get("api_key").is_none());
        assert_eq!(openai["api_key_configured"], true);
        assert_eq!(openai["api_key_hint"], "sk-...9999");
    }

    #[test]
    fn converts_form_json_to_custom_provider_inputs_with_clear_and_validation() {
        let ok = json!({
            "openai": {
                "apiType": "openai_responses",
                "base_url": "https://api.openai.com/v1",
                "clear_api_key": true,
                "models": {
                    "gpt-5": { "context_length": 128000 }
                }
            }
        });
        let inputs = custom_provider_inputs_from_value(ok).unwrap();
        assert_eq!(inputs.len(), 1);
        assert!(inputs[0].clear_api_key);
        assert_eq!(inputs[0].api_key, None);
        assert_eq!(inputs[0].models["gpt-5"].context_length, Some(128_000));

        let bad = json!({
            "p": {
                "apiType": 123,
                "authHeader": true,
                "base_url": 456,
                "api_key": 789,
                "clear_api_key": "true",
                "models": { "m": { "context_length": 0, "max_output_tokens": "1.5" } }
            }
        });
        let issues = custom_provider_inputs_from_value(bad).unwrap_err();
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
