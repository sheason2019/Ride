//! Declarative configuration schema and apply handler for `config.json["mcp"]`.

use crate::config::{self, McpServerConfig};
use crate::ride::kernel::bus::Delivery;
use crate::supervisor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const SCHEMA_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/chat#ext/config-schema";
pub(crate) const APPLY_SELF_CHANNEL: &str =
    "ghcr.io/sheason2019/ride-api/chat#ext/config-apply/@self";

pub(crate) fn mcp_schema_json(current: &Value) -> Value {
    json!({
        "section": config::SECTION,
        "title": "MCP Servers",
        "title_i18n": { "zh": "MCP 服务" },
        "description": "Configure stdio and Streamable HTTP MCP servers and optional inbox subscribers.",
        "description_i18n": { "zh": "配置 stdio 本地进程或 Streamable HTTP 远端 MCP 服务及可选的双向消息订阅者。" },
        "icon": "plug",
        "order": 20,
        "root": {
            "kind": "named_map",
            "item_label": "MCP server",
            "item_label_i18n": { "zh": "MCP 服务" },
            "key_label": "Server name",
            "key_label_i18n": { "zh": "服务名称" },
            "key_placeholder": "e.g. filesystem, feishu",
            "key_placeholder_i18n": { "zh": "例如 filesystem、feishu" },
            "summary_fields": ["type", "command", "url"],
            "fields": [
                {
                    "key": "enabled",
                    "label": "Enabled",
                    "label_i18n": { "zh": "启用" },
                    "schema": {
                        "kind": "boolean",
                        "default": true
                    }
                },
                {
                    "key": "type",
                    "label": "Transport",
                    "label_i18n": { "zh": "传输方式" },
                    "required": true,
                    "schema": {
                        "kind": "select",
                        "default": "stdio",
                        "options": [
                            { "value": "stdio", "label": "Stdio (local process)", "label_i18n": { "zh": "Stdio（本地进程）" } },
                            { "value": "http", "label": "Streamable HTTP", "label_i18n": { "zh": "Streamable HTTP（远端）" } }
                        ]
                    }
                },
                {
                    "key": "command",
                    "label": "Command",
                    "label_i18n": { "zh": "启动命令" },
                    "required": true,
                    "visible_when": { "field": "type", "equals": "stdio" },
                    "schema": {
                        "kind": "string",
                        "placeholder": "e.g. npx, node, python3"
                    }
                },
                {
                    "key": "args",
                    "label": "Arguments",
                    "label_i18n": { "zh": "命令参数" },
                    "visible_when": { "field": "type", "equals": "stdio" },
                    "schema": {
                        "kind": "string_list",
                        "item_placeholder": "Argument",
                        "item_placeholder_i18n": { "zh": "参数" }
                    }
                },
                {
                    "key": "env",
                    "label": "Environment variables",
                    "label_i18n": { "zh": "环境变量" },
                    "visible_when": { "field": "type", "equals": "stdio" },
                    "schema": {
                        "kind": "kv_map",
                        "key_placeholder": "KEY",
                        "value_placeholder": "value",
                        "secret_values": true
                    }
                },
                {
                    "key": "url",
                    "label": "Endpoint URL",
                    "label_i18n": { "zh": "服务地址" },
                    "required": true,
                    "visible_when": { "field": "type", "equals": "http" },
                    "schema": {
                        "kind": "string",
                        "placeholder": "https://example.com/mcp"
                    }
                },
                {
                    "key": "headers",
                    "label": "HTTP headers",
                    "label_i18n": { "zh": "请求头" },
                    "visible_when": { "field": "type", "equals": "http" },
                    "schema": {
                        "kind": "kv_map",
                        "key_placeholder": "Authorization",
                        "value_placeholder": "Bearer ...",
                        "secret_values": true
                    }
                },
                {
                    "key": "subscribers",
                    "label": "Inbox subscribers",
                    "label_i18n": { "zh": "入站消息订阅 Agent" },
                    "description": "Agent IDs or names that receive inbox/submit messages from this server.",
                    "description_i18n": { "zh": "接收该服务推送的 inbox/submit 消息的 Agent ID 或名称。" },
                    "schema": {
                        "kind": "string_list",
                        "item_placeholder": "Agent ID or name",
                        "item_placeholder_i18n": { "zh": "Agent ID 或名称" }
                    }
                },
                {
                    "key": "tips",
                    "label": "Inbound tips",
                    "label_i18n": { "zh": "入站提示语" },
                    "description": "Optional instructions appended to info lines for inbound messages.",
                    "description_i18n": { "zh": "可选：随该服务每条入站消息附加在 info line 中的说明。" },
                    "schema": {
                        "kind": "string",
                        "multiline": true,
                        "empty_as_null": true,
                        "placeholder": "Optional reply guidance",
                        "placeholder_i18n": { "zh": "可选的回复约定" }
                    }
                }
            ]
        },
        "value": current,
    })
}

fn validate_mcp_value(value: Value) -> Result<BTreeMap<String, McpServerConfig>, Vec<String>> {
    if value.is_null() {
        return Ok(BTreeMap::new());
    }
    if !value.is_object() {
        return Err(vec!["mcp config must be a JSON object".into()]);
    }
    let servers: BTreeMap<String, McpServerConfig> =
        serde_json::from_value(value).map_err(|err| vec![err.to_string()])?;
    config::validate(&servers).map_err(|err| vec![err])?;
    Ok(servers)
}

pub(crate) async fn handle_schema() -> Result<Vec<u8>, String> {
    let servers = config::load().await?;
    let current = serde_json::to_value(&servers).map_err(|err| err.to_string())?;
    serde_json::to_vec(&mcp_schema_json(&current)).map_err(|err| err.to_string())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum McpConfigOp {
    Validate { value: Value },
    Save { value: Value },
}

pub(crate) async fn handle_apply(d: &Delivery) -> Result<Vec<u8>, String> {
    let op: McpConfigOp = serde_json::from_slice(&d.payload())
        .map_err(|err| format!("invalid mcp config op: {err}"))?;
    let body = match op {
        McpConfigOp::Validate { value } => match validate_mcp_value(value) {
            Ok(_) => json!({ "ok": true, "issues": [] }),
            Err(issues) => json!({ "ok": false, "issues": issues }),
        },
        McpConfigOp::Save { value } => {
            let servers = match validate_mcp_value(value) {
                Ok(s) => s,
                Err(issues) => {
                    return serde_json::to_vec(&json!({ "ok": false, "issues": issues }))
                        .map_err(|err| err.to_string());
                }
            };
            config::save(&servers).await?;
            supervisor::reconcile(servers.clone());
            json!({ "ok": true, "issues": [], "value": servers })
        }
    };
    serde_json::to_vec(&body).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_exposes_conditional_stdio_and_http_fields() {
        let schema = mcp_schema_json(&json!({}));
        assert_eq!(schema["section"], "mcp");
        assert_eq!(schema["root"]["kind"], "named_map");
        let fields = schema["root"]["fields"].as_array().unwrap();
        let command = fields.iter().find(|f| f["key"] == "command").unwrap();
        assert_eq!(
            command["visible_when"],
            json!({ "field": "type", "equals": "stdio" })
        );
        let url = fields.iter().find(|f| f["key"] == "url").unwrap();
        assert_eq!(
            url["visible_when"],
            json!({ "field": "type", "equals": "http" })
        );
    }

    #[test]
    fn validate_mcp_value_accepts_stdio_and_http_and_rejects_bad_entries() {
        let valid = json!({
            "fs": { "enabled": true, "type": "stdio", "command": "npx", "args": ["-y", "fs"] },
            "remote": { "enabled": true, "type": "http", "url": "https://example.com/mcp" }
        });
        assert_eq!(validate_mcp_value(valid).unwrap().len(), 2);

        let mixed = json!({
            "bad": { "type": "stdio", "command": "npx", "url": "https://example.com/mcp" }
        });
        assert!(validate_mcp_value(mixed).is_err());

        let bad_url = json!({
            "bad": { "type": "http", "url": "ftp://example.com/mcp" }
        });
        assert!(validate_mcp_value(bad_url).is_err());
    }
}
