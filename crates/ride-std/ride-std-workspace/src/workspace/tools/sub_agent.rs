//! `sub_agent`: work handed to a sub-agent of the caller's own. The call
//! returns at once with the task id; the task's ending is watched here and
//! posted back to the parent as a finish notice.

use super::display;
use ride_std_conversation::types_ext::Extra;
use ride_std_conversation::wit::ride::std_provider::types::{
    ContentBlock, ToolDisplayStyle, ToolSpec,
};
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
    pub(super) name: String,
    pub(super) prompt: String,
    /// 创建该子 agent 时使用的模型 id；缺省继承创建者当前的模型。
    #[serde(default)]
    pub(super) model: Option<String>,
}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema::Schema::Object(schemars::schema_for!(SubAgentInput).schema);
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

pub(super) async fn run(agent_id: &str, input: SubAgentInput) -> Result<Value, String> {
    let requested = input.name.trim().to_string();
    if requested.is_empty() {
        return Err("the sub-agent needs a name".into());
    }
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let owner_name = workspace.agent_record(agent_id).await.map_err(fail)?.name;

    // Reuse a sub-agent of the same name when it is already ours; never take
    // over somebody else's agent.
    let children = workspace.descendants(agent_id).await.map_err(fail)?;
    let existing = children.iter().find(|row| row.name == requested);
    let child_id = match existing {
        Some(row) => row.agent_id.clone(),
        None => {
            workspace
                .create_sub_agent(agent_id, Some(requested.clone()), input.model.clone())
                .await
                .map_err(fail)?
                .id
        }
    };

    // Subscribe before the task is posted: `wait_for_item` has to see this
    // item's `TookIn` before it can watch the status that ends it. Posting
    // first loses that event and the watcher waits forever.
    let agent = workspace.agent(&child_id).await.map_err(fail)?;
    let updates = agent.watch().await.map_err(fail)?;

    let mut extra = Extra::new();
    extra.insert(
        "source".into(),
        Value::String(format!("agent:{owner_name}")),
    );
    extra.insert("kind".into(), Value::String("task".into()));
    let item = workspace
        .post(
            &child_id,
            vec![ContentBlock::Text(input.prompt)],
            extra,
            false,
        )
        .await
        .map_err(fail)?
        .to_string();

    let parent = agent_id.to_string();
    let name = requested.clone();
    let watcher = workspace.clone();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        // The runtime stays alive for the whole wait, and the ending travels
        // to the parent that assigned the task, not to a top-level owner the
        // task may not have come from.
        let finish = watcher.watched_finish(agent, updates, &item).await;
        let line = super::report::ended_line(
            &name,
            finish.status,
            finish.answer.as_deref(),
            finish.error.as_deref(),
        );
        let mut extra = Extra::new();
        // The notice is a report from the sub-agent that finished, not from
        // the parent that assigned the task: the UI and the compaction facts
        // read the name from this field.
        extra.insert("source".into(), Value::String(format!("agent:{name}")));
        extra.insert("kind".into(), Value::String("report".into()));
        let _ = watcher
            .post(&parent, vec![ContentBlock::Text(line)], extra, true)
            .await;
    }));

    Ok(json!({
        "task_id": uuid::Uuid::new_v4().to_string(),
        "sub_agent": requested,
        "status": "started"
    }))
}
