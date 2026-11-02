//! `sub_agent`: work handed to a sub-agent of the caller's own. The call
//! returns at once with the task's id; what the task comes to is said by the
//! sub-agent itself, through its `report` tool. A sub-agent already at work
//! takes the task behind the one it is doing.

use crate::agent_runtime::{
    AgentRuntime, AgentRuntimeEvent, DelegateTask, InboxItem, Sender, SenderInfo, WORKER_MEDIA,
};
use crate::tools::{Context, ToolEvent, TypedTool, json, once};
use chrono::Utc;
use futures::stream::BoxStream;
use ride_agent::{Answer, Status};
use ride_ai::{ContentBlock, PromptDelta};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::broadcast::{self, error::RecvError};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct SubAgentInput {
    pub name: String,
    pub prompt: String,
    /// 创建该子 agent 时使用的模型 id；缺省继承创建者当前的模型。仅对
    /// 新创建的子 agent 生效，已存在的子 agent 忽略此字段。
    #[serde(default)]
    pub model: Option<String>,
}

pub(in crate::tools) struct SubAgent(pub Arc<Context>);

impl TypedTool for SubAgent {
    const NAME: &'static str = "sub_agent";
    const DESCRIPTION: &'static str = "把一个任务交给在独立上下文中运行的子 agent，立即返回任务 id。\
        子 agent 会用 `report` 工具向你汇报进展和结果，一次任务可以汇报多次；每条汇报都会以一条\
        新消息唤醒你，并显示在用户界面中。`name` 指向你拥有的子 agent：如果同名子 agent 已存在，\
        它会从已有上下文继续；否则创建一个新的子 agent。忙碌的子 agent 不拒绝任务：新任务排进\
        它的队列，在当前任务完成后依次处理。任务的约束写进 `prompt`。创建时可用 `model` 指定模型 id：重活值得指定\
        强模型，省额度可指定轻模型；缺省继承你当前的模型，已存在的子 agent 忽略该字段。";
    type Input = SubAgentInput;

    fn execute(&self, input: SubAgentInput) -> BoxStream<'_, ToolEvent> {
        once(run_sub_agent(self.0.clone(), input))
    }
}

async fn run_sub_agent(context: Arc<Context>, input: SubAgentInput) -> Answer {
    let requested = input.name.trim().to_string();
    if requested.is_empty() {
        return Err("the sub-agent needs a name".into());
    }
    let ride = context.ride()?;
    let me = context.me().await?;
    let (owner, owner_name, model, effort) = (me.id, me.name, me.model, me.effort);
    // A Story's worker lives under the Story's id, so two Stories can both
    // call their own worker "media".
    let name = if context.narrator {
        format!("{owner}:{requested}")
    } else {
        requested.clone()
    };
    let record = match ride.agent_named(&name).await? {
        Some(agent) if agent.parent_id.as_deref() == Some(owner.as_str()) => agent,
        Some(_) => {
            return Err(format!(
                "the name `{requested}` belongs to an agent that is not yours; choose another"
            )
            .into());
        }
        None => {
            // An explicit model wins over the creator's own; a sub-agent
            // already there keeps the model it was created with.
            ride.create_agent(
                &name,
                input.model.as_deref().or(model.as_deref()),
                effort.as_deref(),
                Some(&owner),
            )
            .await?
        }
    };
    let subagent = ride.agent(&record.id).await?;
    // The inbox is a queue, so a sub-agent already at work takes the task
    // behind the one it is doing: the queue itself waits the busy out, and
    // only a closed agent refuses, which the send below reports. Watching
    // starts before the send, and the wait pairs by the id the send gives
    // back — the id its take-in is told by — so another task's take-in, or
    // the idle the run before it ended in, does not end this task's watch.
    let updates = subagent.watch().await?;
    let parent = context.runtime().await?;
    let prompt = if context.narrator {
        let root = match context.owner().await {
            Ok(owner) => match ride.media_dir(&owner).await {
                Ok(root) => {
                    let _ = tokio::fs::create_dir_all(&root).await;
                    Some(root.display().to_string())
                }
                Err(_) => None,
            },
            Err(_) => None,
        };
        match root {
            Some(root) => {
                format!("【媒体根目录】{root}\n\n{WORKER_MEDIA}\n\n{}", input.prompt)
            }
            None => format!("{WORKER_MEDIA}\n\n{}", input.prompt),
        }
    } else {
        input.prompt
    };
    let content = vec![ContentBlock::Text { text: prompt }];
    let sender = SenderInfo::now(Sender::Agent { name: owner_name });
    let item = subagent
        .send(InboxItem::Prompt(content), Some(sender))
        .await?;

    let task_id = Uuid::new_v4().to_string();
    parent.start_task(DelegateTask {
        id: task_id.clone(),
        kind: "sub_agent".into(),
        label: requested.clone(),
        since: Utc::now(),
        agent: Some(record.id),
    });
    let task = task_id.clone();
    let parent = Arc::downgrade(&parent);
    tokio::spawn(async move {
        let outcome = wait_for_sub_agent(subagent, updates, item).await;
        if let Some(parent) = parent.upgrade() {
            parent.end_task(&task);
        }
        if let Err(error) = outcome {
            eprintln!("warning: sub-agent task `{task}` ended: {error}");
        }
    });

    json(&serde_json::json!({
        "task_id": task_id,
        "sub_agent": requested,
        "status": "started"
    }))
}

/// Waits for the sub-agent to take this task in and settle. Reports are its
/// own way of saying what happened; here only the end of the run is read.
async fn wait_for_sub_agent(
    subagent: Arc<AgentRuntime>,
    updates: broadcast::Receiver<AgentRuntimeEvent>,
    item: String,
) -> Result<(), String> {
    // The handle keeps the sub-agent open for the wait; the updates are what
    // the wait reads.
    let _ = &subagent;
    wait_for_item(updates, &item).await
}

/// Waits for the take-in of `item` and the run that answers it. Two tasks
/// queued before one run takes them in tell their TookIns apart by the ids
/// their sends gave them: the watcher holds out for its own, so a run that
/// ends before its task is taken in does not close it a run early.
async fn wait_for_item(
    mut updates: broadcast::Receiver<AgentRuntimeEvent>,
    item: &str,
) -> Result<(), String> {
    let mut took_in = false;
    loop {
        match updates.recv().await {
            Ok(AgentRuntimeEvent::TookIn(id)) if id == item => took_in = true,
            Ok(AgentRuntimeEvent::PromptDelta(PromptDelta::Text(_))) if took_in => {}
            Ok(AgentRuntimeEvent::Status(status)) if took_in => match status {
                Status::Idle => return Ok(()),
                Status::Interrupted => return Err("sub-agent was interrupted".into()),
                Status::Failed(message) => return Err(format!("sub-agent failed: {message}")),
                Status::Answering | Status::Compacting => {}
            },
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => {
                return Err("sub-agent events were missed".into());
            }
            Err(RecvError::Closed) => {
                return Err("sub-agent closed before finishing".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A task queued behind one a run takes in with it: its watcher holds
    /// out for its own take-in, so the other's take-in, and the idle that
    /// other run ends in, does not close it before its task is even taken
    /// in.
    #[tokio::test]
    async fn a_watcher_pairs_by_the_id_its_task_was_sent_under() {
        let (events, updates) = broadcast::channel(16);
        let wait = tokio::spawn(wait_for_item(updates, "task-b"));

        events
            .send(AgentRuntimeEvent::TookIn("task-a".into()))
            .expect("the other take-in goes out");
        events
            .send(AgentRuntimeEvent::Status(Status::Idle))
            .expect("the other run's idle goes out");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !wait.is_finished(),
            "another task's take-in does not end the wait"
        );

        events
            .send(AgentRuntimeEvent::TookIn("task-b".into()))
            .expect("this take-in goes out");
        events
            .send(AgentRuntimeEvent::Status(Status::Answering))
            .expect("this run's busy goes out");
        events
            .send(AgentRuntimeEvent::Status(Status::Idle))
            .expect("this run's idle goes out");
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("the wait ends")
            .expect("the task runs")
            .expect("the task settles idle");
    }

    /// Once its own take-in is heard, what the run stopped with is what the
    /// watcher reports.
    #[tokio::test]
    async fn a_watcher_reports_what_its_own_run_stopped_with() {
        let (events, updates) = broadcast::channel(16);
        let wait = tokio::spawn(wait_for_item(updates, "task-b"));

        events
            .send(AgentRuntimeEvent::TookIn("task-b".into()))
            .expect("this take-in goes out");
        events
            .send(AgentRuntimeEvent::Status(Status::Interrupted))
            .expect("the stop goes out");
        let stopped = tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .expect("the wait ends")
            .expect("the task runs")
            .expect_err("an interrupted run ends the wait in an error");
        assert_eq!(stopped, "sub-agent was interrupted");
    }
}
