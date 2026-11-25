//! `report`: a sub-agent tells the top-level agent what its task came to.
//! Moved from `workspace/tools/built_in/report.rs`.

use crate::ride::std_protocol::ext::{AgentOpsRequest, PostToAgentOp};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Extra = BTreeMap<String, Value>;

pub(crate) const NAME: &str = "report";

pub(crate) const DESCRIPTION: &str = "向分配任务的顶级 agent 汇报进展或结果。一个任务可以汇报多次；\
    每条汇报都会立即送达，并显示在用户界面中。汇报 `text` 写给 agent 看，写清楚做成了什么、\
    还需要什么。";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub(crate) struct ReportInput {
    pub(crate) text: String,
}

pub(crate) fn spec() -> ToolSpec {
    let schema = schemars::schema::Schema::Object(schemars::schema_for!(ReportInput).schema);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: crate::display("report", ToolDisplayStyle::Prose),
    }
}

pub(crate) async fn run(agent_id: &str, input: ReportInput) -> Result<Value, String> {
    let text = input.text.trim();
    if text.is_empty() {
        return Err("a report needs some text".into());
    }
    let me = crate::profile(agent_id).await?;
    let top = me
        .get("top_agent_id")
        .and_then(Value::as_str)
        .ok_or("only a sub-agent has a task to report")?
        .to_string();
    let name = me.get("name").and_then(Value::as_str).unwrap_or("");
    let mut extra = Extra::new();
    extra.insert("source".into(), Value::String(format!("agent:{name}")));
    extra.insert("kind".into(), Value::String("report".into()));
    crate::ops(AgentOpsRequest::PostToAgent(PostToAgentOp {
        agent_id: top,
        content: vec![ContentBlock::Text(text.to_string())],
        extra_json: (!extra.is_empty()).then(|| serde_json::to_string(&extra).unwrap_or_default()),
        notification: true,
    }))
    .await?;
    Ok(json!({ "text": "已汇报。" }))
}

/// The ending line posted to the parent that assigned the task when a watched
/// task finishes — not to the top-level agent unless that parent is top-level.
pub(crate) fn ended_line(
    name: &str,
    status: &str,
    answer: Option<&str>,
    error: Option<&str>,
) -> String {
    let ending = match status {
        "idle" => "finished".to_string(),
        "interrupted" => "was interrupted".to_string(),
        "failed" => format!("failed: {}", error.unwrap_or("unknown reason")),
        other => format!("could not be watched to its end: {other}"),
    };
    let mut line = format!(
        "sub-agent `{name}` task {ending}. What it did is in its history: \
         audit(action:\"history\", agent:\"{name}\"), then audit(action:\"read\", agent:\"{name}\", record:\"<id>\")."
    );
    if let Some(answer) = answer
        && !answer.trim().is_empty()
    {
        line.push_str(&format!("\nIts last answer: {answer}"));
    }
    line
}

/// Post a finish event to the top-level owner, with a report-shaped extra.
pub(crate) async fn post_finish(
    child_id: &str,
    status: &str,
    answer: Option<&str>,
    error: Option<&str>,
) -> Result<(), String> {
    let child = crate::profile(child_id).await?;
    let parent = child
        .get("parent_id")
        .and_then(Value::as_str)
        .ok_or("the finishing agent has no parent")?;
    let name = child
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(child_id);
    let mut extra = Extra::new();
    extra.insert("source".into(), Value::String(format!("agent:{name}")));
    extra.insert("kind".into(), Value::String("report".into()));
    let _ = crate::ops(AgentOpsRequest::PostToAgent(PostToAgentOp {
        agent_id: parent.to_string(),
        content: vec![ContentBlock::Text(ended_line(name, status, answer, error))],
        extra_json: (!extra.is_empty()).then(|| serde_json::to_string(&extra).unwrap_or_default()),
        notification: true,
    }))
    .await?;
    Ok(())
}
