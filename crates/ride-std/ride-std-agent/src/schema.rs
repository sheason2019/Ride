//! Built-in agent-scoped configuration schema (`agent#ext/config-schema`) and
//! apply handler (`agent#ext/config-apply/@self`) for `ride-std-agent`.

use crate::entities::agents;
use crate::foundation::AgentError;
use crate::ride::std_agent::api::{ExtStateKey, ExtStateWrite};
use crate::storage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const SCHEMA_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-agent#ext/config-schema";
pub(crate) const APPLY_SELF_CHANNEL: &str =
    "ghcr.io/sheason2019/ride-std-agent#ext/config-apply/@self";

const SELF_CALLER: &str = "ghcr.io/sheason2019/ride-std-agent";
const SYSTEM_PROMPT_NAMESPACE: &str = "system_prompt";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentProfileConfig {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
}

#[derive(Deserialize)]
struct SchemaRequest {
    agent_id: String,
}

#[derive(Deserialize)]
struct ApplyRequest {
    op: String,
    agent_id: String,
    value: Value,
}

pub(crate) fn agent_schema_json(current: &AgentProfileConfig) -> Value {
    json!({
        "section": "agent",
        "title": "Agent Profile",
        "title_i18n": { "zh": "Agent 基础配置" },
        "description": "Customize this agent's name, summary, and additional system prompt.",
        "description_i18n": { "zh": "自定义该 Agent 的名称、简介与附加系统提示词。" },
        "icon": "bot",
        "order": 0,
        "root": {
            "kind": "object",
            "fields": [
                {
                    "key": "name",
                    "label": "Name",
                    "label_i18n": { "zh": "名称" },
                    "required": true,
                    "schema": {
                        "kind": "string",
                        "placeholder": "Agent name",
                        "placeholder_i18n": { "zh": "Agent 名称" }
                    }
                },
                {
                    "key": "description",
                    "label": "Description",
                    "label_i18n": { "zh": "简介" },
                    "description": "Short summary shown in the agent list.",
                    "description_i18n": { "zh": "显示在 Agent 列表中的简短说明。" },
                    "schema": {
                        "kind": "string",
                        "empty_as_null": true,
                        "placeholder": "Optional short description",
                        "placeholder_i18n": { "zh": "可选的简短描述" }
                    }
                },
                {
                    "key": "system_prompt",
                    "label": "Custom system prompt",
                    "label_i18n": { "zh": "自定义系统提示词" },
                    "description": "Appended to this agent's system instructions on every turn.",
                    "description_i18n": { "zh": "每轮对话自动附加到该 Agent 的系统指令中。" },
                    "schema": {
                        "kind": "string",
                        "multiline": true,
                        "empty_as_null": true,
                        "placeholder": "Role, constraints, or tone for this agent…",
                        "placeholder_i18n": { "zh": "为该 Agent 设定角色、约束或回复风格…" }
                    }
                }
            ]
        },
        "value": current,
    })
}

pub(crate) fn parse_profile_value(value: Value) -> Result<AgentProfileConfig, Vec<String>> {
    if !value.is_object() {
        return Err(vec!["agent profile config must be a JSON object".into()]);
    }
    let mut cfg: AgentProfileConfig =
        serde_json::from_value(value).map_err(|err| vec![err.to_string()])?;
    cfg.name = cfg.name.trim().to_string();
    if cfg.name.is_empty() {
        return Err(vec!["agent name must not be empty".into()]);
    }
    cfg.description = cfg
        .description
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    cfg.system_prompt = cfg.system_prompt.filter(|s| !s.trim().is_empty());
    Ok(cfg)
}

pub(crate) async fn read_system_prompt(agent_id: &str) -> Result<Option<String>, String> {
    let raw = storage::ext_state_get(
        SELF_CALLER,
        ExtStateKey {
            agent_id: agent_id.to_string(),
            namespace: SYSTEM_PROMPT_NAMESPACE.to_string(),
        },
    )
    .await
    .map_err(|f| f.message)?;
    match raw {
        None => Ok(None),
        Some(json_str) => {
            let parsed: String = serde_json::from_str(&json_str)
                .map_err(|err| format!("corrupt custom system_prompt: {err}"))?;
            Ok((!parsed.trim().is_empty()).then_some(parsed))
        }
    }
}

async fn write_system_prompt(agent_id: &str, prompt: Option<&str>) -> Result<(), String> {
    let value_json = match prompt.filter(|s| !s.trim().is_empty()) {
        Some(text) => serde_json::to_string(text).map_err(|err| err.to_string())?,
        None => "null".to_string(),
    };
    storage::ext_state_set(
        SELF_CALLER,
        ExtStateWrite {
            agent_id: agent_id.to_string(),
            namespace: SYSTEM_PROMPT_NAMESPACE.to_string(),
            value_json,
        },
    )
    .await
    .map_err(|f| f.message)
}

pub(crate) async fn handle_schema(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: SchemaRequest = serde_json::from_slice(payload)
        .map_err(|err| format!("invalid agent config-schema request: {err}"))?;
    let agent_id = req.agent_id.trim();
    if agent_id.is_empty() {
        return Err("agent_id must not be empty".into());
    }
    let reg = agents::get().map_err(|e| e.to_string())?;
    let record = reg.record(agent_id).await.map_err(|e| e.to_string())?;
    let system_prompt = read_system_prompt(agent_id).await?;
    let current = AgentProfileConfig {
        name: record.name,
        description: record.description,
        system_prompt,
    };
    serde_json::to_vec(&agent_schema_json(&current)).map_err(|err| err.to_string())
}

fn is_trusted_config_caller(caller: &str) -> bool {
    caller == "ghcr.io/sheason2019/ride-std-chat" || caller.starts_with("host/")
}

pub(crate) async fn handle_apply(
    d: &crate::ride::kernel::bus::Delivery,
) -> Result<Vec<u8>, String> {
    let req: ApplyRequest = serde_json::from_slice(&d.payload())
        .map_err(|err| format!("invalid agent config-apply payload: {err}"))?;
    let agent_id = req.agent_id.trim();
    if agent_id.is_empty() {
        return Err("agent_id must not be empty".into());
    }
    let reg = agents::get().map_err(|e| e.to_string())?;
    let reply = match req.op.as_str() {
        "validate" => match parse_profile_value(req.value) {
            Err(issues) => json!({ "ok": false, "issues": issues }),
            Ok(cfg) => {
                let _ = reg.record(agent_id).await.map_err(|e| e.to_string())?;
                match reg.validate_name_change(agent_id, &cfg.name).await {
                    Ok(_) => json!({ "ok": true, "issues": [] }),
                    Err(AgentError::Agent { message, .. }) => {
                        json!({ "ok": false, "issues": [message] })
                    }
                    Err(err) => return Err(err.to_string()),
                }
            }
        },
        "save" => {
            let caller = d.meta().caller;
            if !is_trusted_config_caller(&caller) {
                return Err(format!(
                    "forbidden: caller `{caller}` cannot modify agent config"
                ));
            }
            match parse_profile_value(req.value) {
                Err(issues) => json!({ "ok": false, "issues": issues }),
                Ok(mut cfg) => {
                    let _naming = reg.store().naming().await;
                    let _ = reg.record(agent_id).await.map_err(|e| e.to_string())?;
                    match reg.validate_name_change(agent_id, &cfg.name).await {
                        Ok(valid_name) => cfg.name = valid_name,
                        Err(AgentError::Agent { message, .. }) => {
                            return serde_json::to_vec(
                                &json!({ "ok": false, "issues": [message] }),
                            )
                            .map_err(|err| err.to_string());
                        }
                        Err(err) => return Err(err.to_string()),
                    }
                    let next_name = cfg.name.clone();
                    let next_desc = cfg.description.clone();
                    write_system_prompt(agent_id, cfg.system_prompt.as_deref()).await?;
                    reg.update(agent_id, move |row| {
                        row.name = next_name;
                        row.description = next_desc;
                        Ok(())
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    json!({ "ok": true, "issues": [], "value": cfg })
                }
            }
        }
        other => return Err(format!("unsupported agent config-apply op `{other}`")),
    };
    serde_json::to_vec(&reply).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_declares_profile_fields_and_i18n() {
        let current = AgentProfileConfig {
            name: "coder".into(),
            description: Some("Rust helper".into()),
            system_prompt: Some("Always be concise.".into()),
        };
        let schema = agent_schema_json(&current);
        assert_eq!(schema["section"], "agent");
        assert_eq!(schema["order"], 0);
        assert_eq!(schema["root"]["kind"], "object");
        let fields = schema["root"]["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0]["key"], "name");
        assert_eq!(fields[0]["required"], true);
        assert_eq!(fields[1]["key"], "description");
        assert_eq!(fields[1]["schema"]["empty_as_null"], true);
        assert_eq!(fields[2]["key"], "system_prompt");
        assert_eq!(fields[2]["schema"]["multiline"], true);
        assert_eq!(fields[2]["schema"]["empty_as_null"], true);
        assert_eq!(schema["value"]["name"], "coder");
    }

    #[test]
    fn parse_profile_value_normalizes_optional_fields_and_rejects_blank_or_unknown() {
        let ok = parse_profile_value(json!({
            "name": "  reviewer  ",
            "description": "   ",
            "system_prompt": "Line 1\n  Line 2"
        }))
        .unwrap();
        assert_eq!(
            ok,
            AgentProfileConfig {
                name: "reviewer".into(),
                description: None,
                system_prompt: Some("Line 1\n  Line 2".into()),
            }
        );

        let cleared = parse_profile_value(json!({
            "name": "solo",
            "system_prompt": "   \n  "
        }))
        .unwrap();
        assert_eq!(cleared.system_prompt, None);
        assert_eq!(
            serde_json::to_value(&cleared).unwrap(),
            json!({ "name": "solo" })
        );

        assert!(parse_profile_value(json!({ "name": "   " })).is_err());
        assert!(parse_profile_value(json!("not-an-object")).is_err());
        assert!(parse_profile_value(json!({ "name": "a", "bogus": 1 })).is_err());
    }
}
