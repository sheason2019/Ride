//! `sub_agent`: work handed to a sub-agent of the caller's own. The call
//! returns at once with the task id; the task's ending is watched through the
//! agent module and posted back to the parent that assigned it.
//!
//! Who the children are is the workspace's `relations.json`; who the agents are
//! and what they run is `ride-std-agent`'s. This tool asks both.

use super::display;
use crate::agent_api;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayStyle, ToolSpec};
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
        display: display("delegate", ToolDisplayStyle::Code),
    }
}

fn fail(err: impl std::fmt::Display) -> String {
    err.to_string()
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
    let ride = crate::server::workspace().map_err(|err| err.message)?;
    let owner_name = agent_api::record(agent_id).await.map_err(fail)?.name;

    // Reuse a sub-agent of the same name when it is already ours; never take
    // over somebody else's agent. The tree is the workspace's, so the walk is
    // here.
    let existing = agent_api::descendants(&ride, agent_id)
        .await
        .map_err(fail)?
        .into_iter()
        .find(|row| row.name == requested);
    let child_id = match existing {
        Some(row) => row.agent_id,
        None => {
            let parent_model = agent_api::record(agent_id).await.map_err(fail)?.model;
            let model = input.model.or(parent_model);
            // A sub-agent lives under `agents/<id>/` like any other, and its
            // media belongs to the agent at the top of the chain — so a family
            // of any depth shares one media directory.
            let top = agent_api::top_agent_id(&ride, agent_id)
                .await
                .map_err(fail)?;
            let child = agent_api::create(&requested, model.as_deref(), None, Some(&top), true)
                .await
                .map_err(fail)?;
            ride.relations
                .set_parent(&child.meta.id, Some(agent_id))
                .await
                .map_err(fail)?;
            child.meta.id
        }
    };

    let mut extra = crate::doc::Extra::new();
    extra.insert(
        "source".into(),
        Value::String(format!("agent:{owner_name}")),
    );
    extra.insert("kind".into(), Value::String("task".into()));
    // The delivery and its watcher are one request: the agent subscribes to the
    // run before it queues the turn, so a task that ends at once cannot finish
    // before its ending has somewhere to go.
    let item = agent_api::post(
        &child_id,
        vec![ContentBlock::Text(prompt)],
        extra,
        false,
        Some(agent_api::SUB_AGENT_FINISH),
    )
    .await
    .map_err(fail)?;

    Ok(json!({
        "task_id": super::report::task_id(),
        "sub_agent": requested,
        "item_id": item,
        "status": "started"
    }))
}
