//! Declarative module configuration schema AST, Center coordinator
//! (`ghcr.io/sheason2019/ride-api/chat#config`), and Peer RPC proxy
//! (`ghcr.io/sheason2019/ride-std-chat#rpc`).

use crate::ride::kernel::bus::{self, Delivery, ModuleContext, RequestNode, RequestOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use wit_bindgen::rt::async_support::spawn_local;

pub const CONFIG_SCHEMA_GATHER: &str = "host/kernel#config/schema";
pub const CONFIG_APPLY_PREFIX: &str = "host/kernel#config/apply";
pub const AGENT_CONFIG_SCHEMA_GATHER: &str = "ghcr.io/sheason2019/ride-api/agent#ext/config-schema";
pub const AGENT_CONFIG_APPLY_PREFIX: &str = "ghcr.io/sheason2019/ride-api/agent#ext/config-apply";
pub const CHAT_CONFIG_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/chat#config";
pub const CHAT_RPC_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-chat#rpc";
const KERNEL_CONFIG_CHANNEL: &str = "host/kernel#config";
const GATHER_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisibleWhen {
    pub field: String,
    pub equals: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub label_i18n: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigField {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub label_i18n: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub description_i18n: BTreeMap<String, String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<VisibleWhen>,
    pub schema: ConfigNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigNode {
    Object {
        fields: Vec<ConfigField>,
    },
    NamedMap {
        item_label: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        item_label_i18n: BTreeMap<String, String>,
        key_label: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        key_label_i18n: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        key_placeholder_i18n: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        summary_fields: Vec<String>,
        fields: Vec<ConfigField>,
    },
    String {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        placeholder_i18n: BTreeMap<String, String>,
        #[serde(default)]
        multiline: bool,
        #[serde(default)]
        empty_as_null: bool,
    },
    Secret {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        placeholder_i18n: BTreeMap<String, String>,
    },
    Integer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    },
    Boolean {
        #[serde(default)]
        default: bool,
    },
    Select {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        options: Vec<SelectOption>,
    },
    MultiSelect {
        options: Vec<SelectOption>,
    },
    StringList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        item_placeholder_i18n: BTreeMap<String, String>,
    },
    KvMap {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_placeholder: Option<String>,
        #[serde(default)]
        secret_values: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleConfigContribution {
    pub section: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub title_i18n: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub description_i18n: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub order: i32,
    pub root: ConfigNode,
    #[serde(default)]
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleConfigEntry {
    pub module_id: String,
    #[serde(flatten)]
    pub contribution: ModuleConfigContribution,
}

use crate::provider_config::{self, IntegrationUpdateWire, PROVIDER_MODULE_ID};
use crate::ride::std_provider::provider::IntegrationEntry;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChatConfigRpc {
    ListConfigs {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    ValidateConfig {
        module_id: String,
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    SaveConfig {
        module_id: String,
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    SaveIntegrations {
        updates: Vec<IntegrationUpdateWire>,
    },
    ReloadConfigs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConfigApplyRequest {
    op: &'static str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    value: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigApplyResponse {
    pub ok: bool,
    #[serde(default)]
    pub issues: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

pub fn pick_i18n(default: &str, map: &BTreeMap<String, String>, lang: &str) -> String {
    let prefix = lang.split('-').next().unwrap_or(lang).to_ascii_lowercase();
    if let Some(hit) = map
        .get(lang)
        .or_else(|| map.get(&prefix))
        .filter(|s| !s.trim().is_empty())
    {
        return hit.clone();
    }
    default.to_string()
}

pub fn field_default(node: &ConfigNode) -> Value {
    match node {
        ConfigNode::Object { .. } | ConfigNode::NamedMap { .. } | ConfigNode::KvMap { .. } => {
            Value::Object(Map::new())
        }
        ConfigNode::String { default, .. } => default.clone().map_or(Value::Null, Value::String),
        ConfigNode::Secret { .. } => Value::Null,
        ConfigNode::Integer { default, .. } => default.map_or(Value::Null, Value::from),
        ConfigNode::Boolean { default } => Value::Bool(*default),
        ConfigNode::Select { default, options } => default
            .clone()
            .or_else(|| options.first().map(|o| o.value.clone()))
            .map_or(Value::Null, Value::String),
        ConfigNode::MultiSelect { .. } | ConfigNode::StringList { .. } => Value::Array(Vec::new()),
    }
}

pub fn is_field_visible(
    field: &ConfigField,
    obj: &Map<String, Value>,
    fields: &[ConfigField],
) -> bool {
    let Some(cond) = &field.visible_when else {
        return true;
    };
    let actual = obj.get(&cond.field).cloned().unwrap_or_else(|| {
        fields
            .iter()
            .find(|f| f.key == cond.field)
            .map_or(Value::Null, |f| field_default(&f.schema))
    });
    actual == cond.equals
}

/// Recursively strips keys belonging to hidden `visible_when` fields and
/// normalizes empty optional strings/maps so strict deserializers accept edits.
pub fn strip_hidden_fields(node: &ConfigNode, value: &Value) -> Value {
    match node {
        ConfigNode::Object { fields } => clean_object(fields, value),
        ConfigNode::NamedMap { fields, .. } => {
            let mut out = Map::new();
            if let Some(map) = value.as_object() {
                for (k, v) in map {
                    out.insert(k.clone(), clean_object(fields, v));
                }
            }
            Value::Object(out)
        }
        ConfigNode::String { empty_as_null, .. } => match value.as_str() {
            Some(s) if *empty_as_null && s.trim().is_empty() => Value::Null,
            _ => value.clone(),
        },
        _ => value.clone(),
    }
}

fn clean_object(fields: &[ConfigField], value: &Value) -> Value {
    let empty = Map::new();
    let src = value.as_object().unwrap_or(&empty);
    let mut out = Map::new();
    for (k, v) in src {
        if !fields.iter().any(|f| f.key == *k) {
            out.insert(k.clone(), v.clone());
        }
    }
    for field in fields {
        if !is_field_visible(field, src, fields) {
            continue;
        }
        if let Some(raw) = src.get(&field.key) {
            let cleaned = strip_hidden_fields(&field.schema, raw);
            let skip = match &field.schema {
                ConfigNode::String { empty_as_null, .. } => *empty_as_null && cleaned.is_null(),
                ConfigNode::Secret { .. } => cleaned.as_str().is_some_and(|s| s.is_empty()),
                ConfigNode::Integer { .. } => cleaned.is_null(),
                ConfigNode::KvMap { .. } => cleaned.as_object().is_some_and(Map::is_empty),
                ConfigNode::StringList { .. } | ConfigNode::MultiSelect { .. } => {
                    cleaned.as_array().is_some_and(Vec::is_empty)
                }
                _ => false,
            };
            if !skip {
                out.insert(field.key.clone(), cleaned);
            }
        }
    }
    Value::Object(out)
}

fn normalize_agent_id(agent_id: Option<&str>) -> Result<Option<&str>, String> {
    match agent_id {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Err("agent_id must not be empty".into())
            } else {
                Ok(Some(trimmed))
            }
        }
    }
}

async fn fetch_integrations_or_empty() -> Vec<IntegrationEntry> {
    match provider_config::fetch_integrations().await {
        Ok(list) => list,
        Err(err) => {
            eprintln!("chat: provider integrations unavailable: {err}");
            Vec::new()
        }
    }
}

pub(crate) fn resolve_gather_target(
    agent_id: Option<&str>,
) -> Result<(&'static str, Vec<u8>, bus::GatherScope), String> {
    match normalize_agent_id(agent_id)? {
        None => Ok((CONFIG_SCHEMA_GATHER, b"{}".to_vec(), bus::GatherScope::All)),
        Some(id) => {
            let payload =
                serde_json::to_vec(&json!({ "agent_id": id })).map_err(|e| e.to_string())?;
            Ok((AGENT_CONFIG_SCHEMA_GATHER, payload, bus::GatherScope::Local))
        }
    }
}

pub(crate) fn resolve_apply_target(
    module_id: &str,
    op: &'static str,
    value: Value,
    agent_id: Option<&str>,
) -> Result<(String, Vec<u8>), String> {
    let trimmed = module_id.trim();
    if trimmed.is_empty() {
        return Err("module_id must not be empty".into());
    }
    let normalized_agent = normalize_agent_id(agent_id)?;
    let channel = match normalized_agent {
        None => format!("{CONFIG_APPLY_PREFIX}/{trimmed}"),
        Some(_) => format!("{AGENT_CONFIG_APPLY_PREFIX}/{trimmed}"),
    };
    let payload = serde_json::to_vec(&ConfigApplyRequest {
        op,
        agent_id: normalized_agent.map(str::to_string),
        value,
    })
    .map_err(|e| e.to_string())?;
    Ok((channel, payload))
}

async fn gather_modules(agent_id: Option<&str>) -> Result<Vec<ModuleConfigEntry>, String> {
    let (channel, payload, scope) = resolve_gather_target(agent_id)?;
    let contributions = bus::gather(
        channel.to_string(),
        payload,
        bus::GatherOptions {
            scope,
            timeout_ms: Some(GATHER_TIMEOUT_MS),
        },
    )
    .await?;
    let mut entries = Vec::new();
    for c in contributions {
        let raw = match c.outcome {
            Ok(raw) => raw,
            Err(err) => {
                eprintln!(
                    "chat: config-schema contributor `{}` failed: {err}",
                    c.source
                );
                continue;
            }
        };
        if raw.is_empty() {
            continue;
        }
        let contribution = match serde_json::from_slice::<ModuleConfigContribution>(&raw) {
            Ok(contribution) => contribution,
            Err(err) => {
                eprintln!("chat: invalid config-schema from `{}`: {err}", c.source);
                continue;
            }
        };
        entries.push(ModuleConfigEntry {
            module_id: c.source,
            contribution,
        });
    }
    if agent_id.is_none() && !entries.iter().any(|e| e.module_id == PROVIDER_MODULE_ID) {
        match provider_config::fetch_custom_providers_module().await {
            Ok(entry) => entries.push(entry),
            Err(err) => {
                eprintln!("chat: provider custom configs unavailable: {err}");
            }
        }
    }
    entries.sort_by(|a, b| {
        a.contribution
            .order
            .cmp(&b.contribution.order)
            .then_with(|| a.contribution.section.cmp(&b.contribution.section))
            .then_with(|| a.module_id.cmp(&b.module_id))
    });
    Ok(entries)
}

async fn forward_apply(
    module_id: &str,
    op: &'static str,
    value: Value,
    agent_id: Option<&str>,
) -> Result<Value, String> {
    if agent_id.is_none() && module_id.trim() == PROVIDER_MODULE_ID {
        return provider_config::apply_custom_providers(op, value).await;
    }
    let (channel, payload) = resolve_apply_target(module_id, op, value, agent_id)?;
    let raw = bus::request(
        channel,
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: Some(15_000),
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|err| format!("invalid config-apply response: {err}"))
}

async fn handle_center_rpc(d: &Delivery) -> Result<Vec<u8>, String> {
    let req: ChatConfigRpc =
        serde_json::from_slice(&d.payload()).map_err(|err| format!("invalid config rpc: {err}"))?;
    let value = match req {
        ChatConfigRpc::ListConfigs { agent_id } => {
            if agent_id.is_none() {
                json!({
                    "integrations": fetch_integrations_or_empty().await,
                    "modules": gather_modules(None).await?,
                })
            } else {
                json!({ "modules": gather_modules(agent_id.as_deref()).await? })
            }
        }
        ChatConfigRpc::ValidateConfig {
            module_id,
            value,
            agent_id,
        } => forward_apply(&module_id, "validate", value, agent_id.as_deref()).await?,
        ChatConfigRpc::SaveConfig {
            module_id,
            value,
            agent_id,
        } => forward_apply(&module_id, "save", value, agent_id.as_deref()).await?,
        ChatConfigRpc::SaveIntegrations { updates } => {
            let resp = provider_config::save_integrations(updates).await?;
            serde_json::to_value(resp).map_err(|e| e.to_string())?
        }
        ChatConfigRpc::ReloadConfigs => {
            let reload_raw = bus::request(
                KERNEL_CONFIG_CHANNEL.to_string(),
                serde_json::to_vec(&json!({ "op": "reload" })).map_err(|e| e.to_string())?,
                RequestOptions {
                    node: RequestNode::Local,
                    allow_draining: false,
                    target: None,
                    timeout_ms: Some(15_000),
                },
            )
            .await?;
            let changed_sections = parse_reload_changed_sections(&reload_raw)?;
            json!({
                "integrations": fetch_integrations_or_empty().await,
                "modules": gather_modules(None).await?,
                "changed_sections": changed_sections,
            })
        }
    };
    serde_json::to_vec(&value).map_err(|err| err.to_string())
}

pub(crate) fn parse_reload_changed_sections(raw: &[u8]) -> Result<Value, String> {
    let reload_json: Value = serde_json::from_slice(raw)
        .map_err(|err| format!("invalid kernel reload response: {err}"))?;
    match reload_json.get("changed_sections") {
        Some(val) if val.is_array() => Ok(val.clone()),
        _ => Err("kernel reload response missing array `changed_sections`".into()),
    }
}

pub async fn start_center(ctx: ModuleContext) -> Result<(), String> {
    let mut sub = ctx.subscribe(CHAT_CONFIG_CHANNEL.to_string()).await?;
    spawn_local(async move {
        while let Some(d) = sub.next().await {
            spawn_local(async move {
                match handle_center_rpc(&d).await {
                    Ok(bytes) => d.reply(&bytes),
                    Err(err) => d.fail(&err),
                }
            });
        }
    });
    ctx.ready();
    ctx.wait_teardown().await;
    Ok(())
}

pub async fn proxy_peer_rpc(d: &Delivery) -> Result<Vec<u8>, String> {
    bus::request(
        CHAT_CONFIG_CHANNEL.to_string(),
        d.payload(),
        RequestOptions {
            node: RequestNode::Center,
            allow_draining: false,
            target: None,
            timeout_ms: Some(15_000),
        },
    )
    .await
}

pub async fn call_center_config(req: &ChatConfigRpc) -> Result<Value, String> {
    let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let raw = bus::request(
        CHAT_CONFIG_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Center,
            allow_draining: false,
            target: None,
            timeout_ms: Some(15_000),
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|err| err.to_string())
}

#[cfg(test)]
pub(crate) fn sample_mcp_node() -> ConfigNode {
    serde_json::from_value(json!({
        "kind": "named_map",
        "item_label": "Server",
        "key_label": "Name",
        "summary_fields": ["type", "command", "url"],
        "fields": [
            { "key": "enabled", "label": "Enabled", "schema": { "kind": "boolean", "default": true } },
            {
                "key": "type",
                "label": "Type",
                "schema": {
                    "kind": "select",
                    "default": "stdio",
                    "options": [
                        { "value": "stdio", "label": "Stdio" },
                        { "value": "http", "label": "HTTP" }
                    ]
                }
            },
            {
                "key": "command",
                "label": "Command",
                "visible_when": { "field": "type", "equals": "stdio" },
                "schema": { "kind": "string" }
            },
            {
                "key": "url",
                "label": "URL",
                "visible_when": { "field": "type", "equals": "http" },
                "schema": { "kind": "string" }
            }
        ]
    }))
    .expect("parse mcp node")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_hidden_fields_omits_inactive_conditional_keys_and_preserves_unknown_keys() {
        let node = sample_mcp_node();
        let dirty = json!({
            "fs": {
                "type": "stdio",
                "command": "npx",
                "url": "https://stale.example/mcp",
                "pricing": { "input": 0.075, "output": 0.25 }
            },
            "remote": {
                "type": "http",
                "command": "stale-cmd",
                "url": "https://ok.example/mcp"
            }
        });
        let cleaned = strip_hidden_fields(&node, &dirty);
        assert_eq!(
            cleaned,
            json!({
                "fs": {
                    "type": "stdio",
                    "command": "npx",
                    "pricing": { "input": 0.075, "output": 0.25 }
                },
                "remote": { "type": "http", "url": "https://ok.example/mcp" }
            })
        );
    }

    #[test]
    fn deserializes_full_module_config_contribution() {
        let entry: ModuleConfigContribution = serde_json::from_value(json!({
            "section": "providers",
            "title": "Models",
            "title_i18n": { "zh": "模型" },
            "order": 10,
            "root": sample_mcp_node(),
            "value": {}
        }))
        .expect("parse contribution");
        assert_eq!(entry.section, "providers");
        assert_eq!(pick_i18n(&entry.title, &entry.title_i18n, "zh-CN"), "模型");
        assert_eq!(pick_i18n(&entry.title, &entry.title_i18n, "en"), "Models");
    }

    #[test]
    fn parse_reload_changed_sections_rejects_malformed_json_and_missing_array() {
        assert!(parse_reload_changed_sections(b"not json").is_err());
        assert!(parse_reload_changed_sections(br#"{"reloaded":true}"#).is_err());
        assert!(parse_reload_changed_sections(br#"{"changed_sections":"mcp"}"#).is_err());
        assert_eq!(
            parse_reload_changed_sections(br#"{"reloaded":true,"changed_sections":["mcp"]}"#)
                .unwrap(),
            json!(["mcp"])
        );
    }

    #[test]
    fn resolve_gather_and_apply_targets_split_workspace_and_agent_scopes() {
        let (ws_ch, ws_payload, ws_scope) = resolve_gather_target(None).unwrap();
        assert_eq!(ws_ch, CONFIG_SCHEMA_GATHER);
        assert_eq!(ws_payload, b"{}");
        assert_eq!(ws_scope, bus::GatherScope::All);

        let (ag_ch, ag_payload, ag_scope) = resolve_gather_target(Some("  agent-1  ")).unwrap();
        assert_eq!(ag_ch, AGENT_CONFIG_SCHEMA_GATHER);
        assert_eq!(
            serde_json::from_slice::<Value>(&ag_payload).unwrap(),
            json!({ "agent_id": "agent-1" })
        );
        assert_eq!(ag_scope, bus::GatherScope::Local);
        assert!(resolve_gather_target(Some("   ")).is_err());

        let (ws_apply_ch, ws_apply_payload) = resolve_apply_target(
            "ghcr.io/sheason2019/ride-std-provider",
            "save",
            json!({ "a": 1 }),
            None,
        )
        .unwrap();
        assert_eq!(
            ws_apply_ch,
            "host/kernel#config/apply/ghcr.io/sheason2019/ride-std-provider"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&ws_apply_payload).unwrap(),
            json!({ "op": "save", "value": { "a": 1 } })
        );

        let (ag_apply_ch, ag_apply_payload) = resolve_apply_target(
            "ghcr.io/sheason2019/ride-std-agent",
            "validate",
            json!({ "name": "alice" }),
            Some("agent-1"),
        )
        .unwrap();
        assert_eq!(
            ag_apply_ch,
            "ghcr.io/sheason2019/ride-api/agent#ext/config-apply/ghcr.io/sheason2019/ride-std-agent"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&ag_apply_payload).unwrap(),
            json!({ "op": "validate", "agent_id": "agent-1", "value": { "name": "alice" } })
        );

        assert!(resolve_apply_target(" ", "save", json!({}), None).is_err());
        assert!(resolve_apply_target("local/m", "save", json!({}), Some("")).is_err());
    }

    #[test]
    fn chat_config_rpc_serializes_optional_agent_id_cleanly() {
        let ws: ChatConfigRpc = serde_json::from_value(json!({ "op": "list_configs" })).unwrap();
        assert_eq!(ws, ChatConfigRpc::ListConfigs { agent_id: None });
        assert_eq!(
            serde_json::to_value(&ws).unwrap(),
            json!({ "op": "list_configs" })
        );

        let ag: ChatConfigRpc = serde_json::from_value(json!({
            "op": "save_config",
            "module_id": "ghcr.io/sheason2019/ride-std-agent",
            "agent_id": "agent-1",
            "value": { "name": "alpha" }
        }))
        .unwrap();
        assert_eq!(
            ag,
            ChatConfigRpc::SaveConfig {
                module_id: "ghcr.io/sheason2019/ride-std-agent".into(),
                value: json!({ "name": "alpha" }),
                agent_id: Some("agent-1".into()),
            }
        );
    }
}
