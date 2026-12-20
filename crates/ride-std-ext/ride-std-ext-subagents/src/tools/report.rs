//! `report`: a sub-agent tells the agent that owns it what its task came to.

use super::display;
use crate::api;
use crate::ride::std_agent::events::Status;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const NAME: &str = "report";

pub(super) const DESCRIPTION: &str = "向委派你任务的上级 agent 汇报进展或结果。一个任务可以汇报多次；\
    每条汇报都会立即送达，并显示在用户界面中。汇报 `text` 写给上级 agent 看，写清楚做成了什么、\
    还需要什么。";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub(super) struct ReportInput {
    pub(super) text: String,
}

use serde::Serialize;

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema_for!(ReportInput);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display(
            "message-square",
            "Reported",
            "汇报了进度",
            "Reporting",
            "正在汇报进度",
            ToolDisplayStyle::Prose,
            None,
        ),
    }
}

pub(super) async fn run(agent_id: &str, arguments_json: &str) -> Result<Value, String> {
    let input: ReportInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid report arguments: {err}"))?;
    let text = input.text.trim();
    if text.is_empty() {
        return Err("a report needs some text".into());
    }
    let views = api::list().await?;
    let caller = views
        .iter()
        .find(|v| v.meta.id == agent_id)
        .ok_or_else(|| format!("agent `{agent_id}` not found"))?;
    let rel = crate::relation_of(caller)
        .ok_or_else(|| "only a sub-agent can report to its parent".to_string())?;
    let mut extra = serde_json::Map::new();
    let source = format!("agent:{}", rel.name);
    extra.insert("source".into(), Value::String(source.clone()));
    extra.insert("kind".into(), Value::String("report".into()));
    api::post(
        &rel.parent_id,
        vec![
            ContentBlock::Info(format!("[source: {source}] [kind: report]")),
            ContentBlock::Text(text.to_string()),
        ],
        extra,
        true,
    )
    .await?;
    Ok(json!({ "text": "已汇报。" }))
}

/// The ending line posted to the parent that assigned the task when a watched
/// task finishes — not to the top-level agent unless that parent is top-level.
pub(crate) fn ended_line(status: &Status, answer: Option<&str>, name: &str) -> String {
    let ending = match status {
        Status::Idle => "finished".to_string(),
        Status::Interrupted => "was interrupted".to_string(),
        Status::Failed(reason) => format!("failed: {reason}"),
        _ => "could not be watched to its end".to_string(),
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
