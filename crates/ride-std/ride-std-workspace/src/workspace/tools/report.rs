//! `report`: a sub-agent tells the agent that owns it what its task came to.

use super::display;
use ride_std_conversation::types_ext::Extra;
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, ToolDisplayStyle, ToolSpec,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const NAME: &str = "report";

pub(super) const DESCRIPTION: &str = "向分配任务的顶级 agent 汇报进展或结果。一个任务可以汇报多次；\
    每条汇报都会立即送达，并显示在用户界面中。汇报 `text` 写给 agent 看，写清楚做成了什么、\
    还需要什么。";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub(super) struct ReportInput {
    pub(super) text: String,
}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema::Schema::Object(schemars::schema_for!(ReportInput).schema);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display("report", ToolDisplayStyle::Prose),
    }
}

pub(super) async fn run(agent_id: &str, input: ReportInput) -> Result<Value, String> {
    let text = input.text.trim();
    if text.is_empty() {
        return Err("a report needs some text".into());
    }
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let top = workspace
        .top_agent_id(agent_id)
        .await
        .map_err(|err| err.to_string())?;
    let name = workspace
        .agent_record(agent_id)
        .await
        .map_err(|err| err.to_string())?
        .name;
    let mut extra = Extra::new();
    extra.insert("source".into(), Value::String(format!("agent:{name}")));
    extra.insert("kind".into(), Value::String("report".into()));
    workspace
        .post(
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
pub(super) fn ended_line(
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
