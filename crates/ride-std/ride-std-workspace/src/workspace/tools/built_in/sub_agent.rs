//! `sub_agent`: work handed to a sub-agent of the caller's own. The call
//! returns at once with the task's id; what the task comes to is said by the
//! sub-agent itself, through its `report` tool. A sub-agent already at work
//! takes the task behind the one it is doing.
//!
//! However a task ends, the caller is woken once by a line saying so — unless
//! the user stopped the caller: what the user stopped stays stopped, and the
//! line waits in its inbox for the next turn the user asks for. A sub-agent
//! that dies — a provider refusing the request, a process cut off — stops
//! reporting, and a caller that only hears reports waits forever; the line is
//! what it hears instead, and the `audit` tool is how it finds out what the
//! sub-agent really did.

use crate::workspace::conversation::{
    AgentRuntime, AgentRuntimeEvent, Ending, InboxItem, Sender, SenderInfo, wait_for_item,
};
use crate::workspace::engine::Answer;
use crate::workspace::ride::Ride;
use crate::workspace::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use ride_std_core::types::ContentBlock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct SubAgentInput {
    pub name: String,
    pub prompt: String,
    /// 创建该子 agent 时使用的模型 id；缺省继承创建者当前的模型。仅对
    /// 新创建的子 agent 生效，已存在的子 agent 忽略该字段。
    #[serde(default)]
    pub model: Option<String>,
}

pub(in crate::workspace::tools) struct SubAgent(pub Arc<Context>);

impl TypedTool for SubAgent {
    const NAME: &'static str = "sub_agent";
    const DESCRIPTION: &'static str = "把一个任务交给在独立上下文中运行的子 agent，立即返回任务 id。\
        子 agent 会用 `report` 工具向你汇报进展和结果，一次任务可以汇报多次；每条汇报都会以一条\
        新消息唤醒你，并显示在用户界面中。任务结束时你还会收到一条结束通知（完成 / 失败原因 / \
        中断），细节可用 `audit` 查它的历史；若你已被用户 interrupt，结束通知不会唤醒你，\
        会留在收件箱等你下一次被唤起时读到。`name` 指向你拥有的子 agent：如果同名子 agent 已存在，\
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
    let name = requested.clone();
    let id = match ride.agent_named(&name).await? {
        Some(agent) if agent.parent_id.as_deref() == Some(owner.as_str()) => agent.id,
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
            .id
        }
    };
    let prompt = input.prompt;
    let content = vec![ContentBlock::Text { text: prompt }];
    let sender = SenderInfo::now(Sender::Agent { name: owner_name });
    // Run the onion policy before opening the sub-agent. Opening it first
    // would put an idle row in `open_ids` while this await yields across the
    // bus; the listing then pushes that idle row and holds this id's throttle
    // window, so the answering state the send writes arrives too late.
    let ingest = crate::onion::prompt_ingest(crate::ride::std::context::PromptIngestContext {
        state: Vec::new(),
        agent_id: id.clone(),
        entry_id: Uuid::new_v4().to_string(),
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        sender_json: serde_json::to_string(&sender).ok(),
        accepted: true,
    })
    .await?;
    if !ingest.accepted {
        return Err("the sub-agent task was refused by an onion policy".into());
    }
    let content: Vec<ContentBlock> = serde_json::from_str(&ingest.content_json).unwrap_or(content);
    let subagent = ride.agent(&id).await?;
    // The inbox is a queue, so a sub-agent already at work takes the task
    // behind the one it is doing: the queue itself waits the busy out, and
    // only a closed agent refuses, which the send below reports. Watching
    // starts before the send, and the wait pairs by the id the send gives
    // back — the id its take-in is told by — so another task's take-in, or
    // the idle the run before it ended in, does not end this task's watch.
    let updates = subagent.watch().await?;
    let item = subagent
        .send(InboxItem::Prompt(content), Some(sender))
        .await?;

    let task_id = Uuid::new_v4().to_string();
    spawn_report_on_finish(
        Arc::downgrade(&ride),
        owner,
        name,
        task_id.clone(),
        updates,
        item,
        Some(subagent),
    );

    json(&serde_json::json!({
        "task_id": task_id,
        "sub_agent": requested,
        "status": "started"
    }))
}

/// Tells the caller `owner` how the task `item` came to an end, once it does:
/// one line saying which task, how it ended, and how to read what it did —
/// never what it said, since the words are the history's and `audit` reads
/// them. `hold` is the runtime the wait keeps open, for a task this call
/// started; a task a boot resumed has none, the runtime being the one the
/// recovery already opened.
///
/// The piece both a sub-agent's `sub_agent` call and a recovered sub-agent's
/// boot need, spelled once: a report that differed between them would tell a
/// caller two things about one task.
pub(crate) fn spawn_report_on_finish(
    ride: Weak<Ride>,
    owner: String,
    name: String,
    task: String,
    updates: broadcast::Receiver<AgentRuntimeEvent>,
    item: String,
    hold: Option<Arc<AgentRuntime>>,
) {
    crate::platform::rt::spawn(async move {
        let ended = wait_for_item(updates, &item).await;
        // The handle keeps the sub-agent open for as long as the wait does.
        drop(hold);
        let line = ended_line(&name, &task, &ended);
        let sender = SenderInfo::now(Sender::Report { name: name.clone() });
        let Some(ride) = ride.upgrade() else {
            return;
        };
        if let Ok(caller) = ride.agent(&owner).await
            && let Err(err) = caller
                .notify(
                    InboxItem::Prompt(vec![ContentBlock::Text { text: line }]),
                    Some(sender),
                )
                .await
        {
            eprintln!("warning: sub-agent task `{task}` was not reported to `{owner}`: {err}");
        }
    });
}

/// What a caller is told a task ended as: which task, how it ended, and how to
/// read what it did.
fn ended_line(name: &str, task: &str, ended: &Result<Ending, String>) -> String {
    let ending = match ended {
        Ok(Ending::Idle) => "finished".to_string(),
        Ok(Ending::Interrupted) => "was interrupted".to_string(),
        Ok(Ending::Failed(message)) => format!("failed: {message}"),
        Err(err) => format!("could not be watched to its end: {err}"),
    };
    format!(
        "sub-agent `{name}` task `{task}` {ending}. What it did is in its history: \
         audit(action:\"history\", agent:\"{name}\"), then audit(action:\"read\", agent:\"{name}\", record:\"<id>\")."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_task_is_told_as_finished() {
        let line = ended_line("scout", "t1", &Ok(Ending::Idle));
        assert!(line.contains("`scout`"), "{line}");
        assert!(line.contains("`t1`"), "{line}");
        assert!(line.contains("finished"), "{line}");
        assert!(
            line.contains("audit(action:\"history\", agent:\"scout\")"),
            "{line}"
        );
    }

    #[test]
    fn a_failure_carries_what_broke() {
        let line = ended_line(
            "scout",
            "t1",
            &Ok(Ending::Failed("inference_failed".into())),
        );
        assert!(line.contains("failed: inference_failed"), "{line}");
        assert!(!line.contains("finished"), "{line}");
    }

    #[test]
    fn a_cut_run_and_a_lost_watch_are_told_apart() {
        let cut = ended_line("scout", "t1", &Ok(Ending::Interrupted));
        assert!(cut.contains("was interrupted"), "{cut}");
        let lost = ended_line("scout", "t1", &Err("sub-agent events were missed".into()));
        assert!(lost.contains("events were missed"), "{lost}");
        assert!(!lost.contains("finished"), "{lost}");
    }
}
