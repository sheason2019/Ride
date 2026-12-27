//! `sub_agent`: work handed to a sub-agent of the caller's own.

use super::display;
use crate::api;
use crate::contract::{ContentBlock, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const NAME: &str = "sub_agent";

pub(super) const DESCRIPTION: &str = "把一个任务交给在独立上下文中运行的子 agent，立即返回任务 id。子 agent 会用 `report` 工具向你汇报进展和结果，\
    一次任务可以汇报多次；每条汇报都会以一条 `send_from: agent:<name>` 的新消息唤醒你，\
    并显示在用户界面中——按汇报推进工作，需要更多信息时再给它新的任务。任务结束时你还会收到一条结束通知（完成 / 失败原因 / 中断），细节可用 \
    `audit` 查它的历史；若你已被用户 interrupt，结束通知不会唤醒你，会留在收件箱等你下一次被唤起时读到。`name` \
    指向你拥有的子 agent：如果同名子 agent 已存在，它会从已有上下文继续；否则创建一个新的子 agent。忙碌的子 agent \
    不拒绝任务：新任务排进它的队列，在当前任务完成后依次处理；用 `sub_agents` 查看你拥有的子 agent 及各自状态。任务的约束写进 \
    `prompt`。创建时可用 `model` 指定模型 id：重活值得指定强模型，省额度可指定轻模型；缺省继承你当前的模型，已存在的子 \
    agent 忽略该字段。";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub(super) struct SubAgentInput {
    /// 子 agent 的名字：同名已存在时从它的上下文继续。
    pub(super) name: String,
    /// 任务的约束，写给子 agent 看。
    pub(super) prompt: String,
    /// 创建该子 agent 时使用的模型 id；缺省继承创建者当前的模型。
    #[serde(default)]
    pub(super) model: Option<String>,
}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema_for!(SubAgentInput);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display(
            "git-branch",
            "Delegated",
            "委派了子任务",
            "Delegating",
            "正在委派子任务",
            ToolDisplayStyle::Code,
            Some("name"),
        ),
    }
}

fn resolve_reused_child_sync_model(
    requested_model: Option<&str>,
    owner_model: Option<&str>,
    child_current_model: Option<&str>,
) -> Option<String> {
    let next = requested_model
        .or(owner_model)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let current = child_current_model.map(str::trim).filter(|s| !s.is_empty());
    (current != Some(next)).then(|| next.to_string())
}

pub(super) async fn run(agent_id: &str, arguments_json: &str) -> Result<Value, String> {
    let input: SubAgentInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid sub_agent arguments: {err}"))?;
    let requested = input.name.trim().to_string();
    if requested.is_empty() {
        return Err("the sub-agent needs a name".into());
    }
    let prompt = input.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("the sub-agent needs a task".into());
    }
    let views = api::list().await?;
    let owner = views
        .iter()
        .find(|view| view.meta.id == agent_id)
        .ok_or_else(|| format!("agent `{agent_id}` not found"))?;
    let owner_name = crate::state::relation_of(owner)
        .map(|r| r.name)
        .unwrap_or_else(|| owner.meta.name.clone());
    let requested_model = input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let owner_model = owner
        .meta
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let existing = api::descendants_of(&views, agent_id)
        .into_iter()
        .find(|row| row.name == requested);
    let (child_id, child_current_model, reused) = match existing {
        Some(row) => {
            let current_model = views
                .iter()
                .find(|v| v.meta.id == row.agent_id)
                .and_then(|v| v.meta.model.clone());
            (row.agent_id, current_model, true)
        }
        None => {
            let model = requested_model.clone().or_else(|| owner_model.clone());
            if model.is_none() {
                return Err(
                    "no model specified and parent agent has no model; pass `model` explicitly"
                        .into(),
                );
            }
            let child = api::create(&requested, model.as_deref(), agent_id).await?;
            (child.meta.id, child.meta.model, false)
        }
    };

    let mut extra = serde_json::Map::new();
    let source = format!("agent:{owner_name}");
    extra.insert("source".into(), Value::String(source.clone()));
    extra.insert("kind".into(), Value::String("task".into()));
    let content = vec![
        ContentBlock::Info(format!("[source: {source}] [kind: task]")),
        ContentBlock::Text(prompt),
    ];
    let item = match api::post_structured(&child_id, content.clone(), extra.clone(), false).await {
        Ok(id) => id,
        Err(err) if reused && err.is_model_error() => {
            let Some(next_model) = resolve_reused_child_sync_model(
                requested_model.as_deref(),
                owner_model.as_deref(),
                child_current_model.as_deref(),
            ) else {
                return Err(err.message);
            };
            api::set_model(&child_id, &next_model).await?;
            api::post_structured(&child_id, content, extra, false)
                .await
                .map_err(|e| e.message)?
        }
        Err(err) => return Err(err.message),
    };
    api::watch_task(&child_id, &item).await;

    Ok(json!({
        "task_id": uuid::Uuid::new_v4().to_string(),
        "sub_agent": requested,
        "item_id": item,
        "status": "started"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reused_child_sync_model_prefers_explicit_then_owner_and_avoids_noop() {
        assert_eq!(
            resolve_reused_child_sync_model(None, Some("glm-5.3-flash"), Some("GLM-5.3-flash")),
            Some("glm-5.3-flash".into())
        );
        assert_eq!(
            resolve_reused_child_sync_model(
                Some("glm-5.4"),
                Some("glm-5.3-flash"),
                Some("GLM-5.3-flash")
            ),
            Some("glm-5.4".into())
        );
        assert_eq!(
            resolve_reused_child_sync_model(None, Some("glm-5.3-flash"), Some("glm-5.3-flash")),
            None
        );
        assert_eq!(
            resolve_reused_child_sync_model(None, Some("   "), Some("GLM-5.3-flash")),
            None
        );
        assert_eq!(
            resolve_reused_child_sync_model(None, Some("glm-5.4"), None),
            Some("glm-5.4".into())
        );
    }
}
