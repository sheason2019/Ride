//! `sub_agent`: work handed to a sub-agent of the caller's own. Moved from
//! `workspace/tools/built_in/sub_agent.rs`. The call returns at once with the
//! task id; what the task comes to is reported through `CORE_AGENT_OPS` watch
//! events, which `lib.rs` turns into a message to the top-level caller.

use crate::ops;
use crate::ride::std_protocol::ext::{
    AgentOpsRequest, CreateSubAgentOp, PostToAgentOp, WatchSubAgentOp,
};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Extra = BTreeMap<String, Value>;

pub(crate) const NAME: &str = "sub_agent";

pub(crate) const DESCRIPTION: &str = "把一个任务交给在独立上下文中运行的子 agent，立即返回任务 id。\
    子 agent 会用 `report` 工具向你汇报进展和结果，一次任务可以汇报多次；每条汇报都会以一条\
    新消息唤醒你，并显示在用户界面中。任务结束时你还会收到一条结束通知（完成 / 失败原因 / \
    中断），细节可用 `audit` 查它的历史；若你已被用户 interrupt，结束通知不会唤醒你，\
    会留在收件箱等你下一次被唤起时读到。`name` 指向你拥有的子 agent：如果同名子 agent 已存在，\
    它会从已有上下文继续；否则创建一个新的子 agent。忙碌的子 agent 不拒绝任务：新任务排进\
    它的队列，在当前任务完成后依次处理。任务的约束写进 `prompt`。创建时可用 `model` 指定模型 id：重活值得指定\
    强模型，省额度可指定轻模型；缺省继承你当前的模型，已存在的子 agent 忽略该字段。";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub(crate) struct SubAgentInput {
    pub(crate) name: String,
    pub(crate) prompt: String,
    /// 创建该子 agent 时使用的模型 id；缺省继承创建者当前的模型。
    #[serde(default)]
    pub(crate) model: Option<String>,
}

pub(crate) fn spec() -> ToolSpec {
    let schema = schemars::schema::Schema::Object(schemars::schema_for!(SubAgentInput).schema);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: crate::display("delegate", ToolDisplayStyle::Code),
    }
}

pub(crate) async fn run(agent_id: &str, input: SubAgentInput) -> Result<Value, String> {
    let requested = input.name.trim().to_string();
    if requested.is_empty() {
        return Err("the sub-agent needs a name".into());
    }
    let me = crate::profile(agent_id).await?;
    let owner = me
        .get("agent_id")
        .and_then(Value::as_str)
        .unwrap_or(agent_id)
        .to_string();
    let owner_name = me.get("name").and_then(Value::as_str).unwrap_or("");

    // Reuse a sub-agent of the same name when it is already ours; never take
    // over somebody else's agent.
    let children_value = ops(AgentOpsRequest::ListDescendants(owner.clone())).await?;
    let children: Vec<Value> =
        serde_json::from_value(children_value.unwrap_or(json!([]))).unwrap_or_default();
    let existing = children
        .iter()
        .find(|row| row.get("name").and_then(Value::as_str) == Some(requested.as_str()));
    let child_id = match existing {
        Some(row) => row
            .get("agent_id")
            .and_then(Value::as_str)
            .ok_or("a child without an id")?
            .to_string(),
        None => {
            let created = ops(AgentOpsRequest::CreateSubAgent(CreateSubAgentOp {
                parent_id: owner.clone(),
                name: Some(requested.clone()),
                model: input.model.clone(),
            }))
            .await?
            .ok_or("the sub-agent was not created")?;
            created
                .get("agent_id")
                .and_then(Value::as_str)
                .ok_or("the created child has no id")?
                .to_string()
        }
    };

    let mut extra = Extra::new();
    extra.insert(
        "source".into(),
        Value::String(format!("agent:{owner_name}")),
    );
    extra.insert("kind".into(), Value::String("task".into()));
    let posted = ops(AgentOpsRequest::PostToAgent(PostToAgentOp {
        agent_id: child_id.clone(),
        content: vec![ContentBlock::Text(input.prompt)],
        extra_json: (!extra.is_empty()).then(|| serde_json::to_string(&extra).unwrap_or_default()),
        notification: false,
    }))
    .await?
    .ok_or("the task was not delivered")?;
    let item_id = posted
        .get("item_id")
        .and_then(Value::as_str)
        .ok_or("the delivery returned no item id")?
        .to_string();

    // Watch before returning: the event carries how the task ended.
    ops(AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
        agent_id: child_id,
        item_id,
        sink_channel: crate::FINISH_CHANNEL.to_string(),
    }))
    .await?;

    Ok(json!({
        "task_id": uuid::Uuid::new_v4().to_string(),
        "sub_agent": requested,
        "status": "started"
    }))
}
