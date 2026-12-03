//! `report`: a sub-agent tells the agent that owns it what its task came to.

use super::display;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const NAME: &str = "report";

pub(super) const DESCRIPTION: &str = "向分配任务的顶级 agent 汇报进展或结果。一个任务可以汇报多次；\
    每条汇报都会立即送达，并显示在用户界面中。汇报 `text` 写给 agent 看，写清楚做成了什么、\
    还需要什么。";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub(super) struct ReportInput {
    pub(super) text: Option<String>,
}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema_for!(ReportInput);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display("report", ToolDisplayStyle::Prose),
    }
}

pub(super) async fn run(agent_id: &str, arguments_json: &str) -> Result<Value, String> {
    let input: ReportInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid report arguments: {err}"))?;
    let text = input.text.unwrap_or_default();
    let text = text.trim();
    if text.is_empty() {
        return Err("a report needs some text".into());
    }
    let ride = crate::server::workspace().map_err(|err| err.message)?;
    let top = crate::agent_api::top_agent_id(&ride, agent_id)
        .await
        .map_err(|err| err.to_string())?;
    let name = crate::agent_api::record(&ride, agent_id)
        .await
        .map_err(|err| err.to_string())?
        .name;
    let mut extra = crate::doc::Extra::new();
    extra.insert("source".into(), Value::String(format!("agent:{name}")));
    extra.insert("kind".into(), Value::String("report".into()));
    crate::agent_api::post(
        &ride,
        &top,
        vec![ContentBlock::Text(text.to_string())],
        extra,
        true,
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(json!({ "text": "已汇报。" }))
}

/// The ending line posted to the parent that assigned the task when a watched
/// task finishes — not to the top-level agent unless that parent is top-level.
pub(crate) fn ended_line(finish: &Finish, name: &str) -> String {
    let ending = match finish.status.as_str() {
        "idle" => "finished".to_string(),
        "interrupted" => "was interrupted".to_string(),
        "failed" => format!(
            "failed: {}",
            finish.error.as_deref().unwrap_or("unknown reason")
        ),
        other => format!("could not be watched to its end: {other}"),
    };
    let mut line = format!(
        "sub-agent `{name}` task {ending}. What it did is in its history: \
         audit(action:\"history\", agent:\"{name}\"), then audit(action:\"read\", agent:\"{name}\", record:\"<id>\")."
    );
    if let Some(answer) = finish.answer.as_deref()
        && !answer.trim().is_empty()
    {
        line.push_str(&format!("\nIts last answer: {answer}"));
    }
    line
}

/// A watched task's ending, as the agent module posts it back.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct Finish {
    pub(crate) agent_id: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) answer: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

/// The `task_id` a `sub_agent` call answers with: unique per call, so a parent
/// can tell two delegations apart.
pub(super) fn task_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
