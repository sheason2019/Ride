//! Multi-agent orchestration tools: `sub_agent`, `sub_agents`, `audit`, `report`.

mod audit;
mod report;
mod sub_agent;
mod sub_agents;

use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse};
use crate::ride::std_provider::types::{
    ContentBlock, I18nLabel, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
};

pub(crate) use report::ended_line;

pub(crate) fn specs(subagent: bool) -> Vec<ToolSpec> {
    let mut all = vec![sub_agent::spec(), sub_agents::spec(), audit::spec()];
    if subagent {
        all.push(report::spec());
    }
    all
}

pub(crate) fn display(
    icon: &str,
    label: &str,
    label_zh: &str,
    running: &str,
    running_zh: &str,
    style: ToolDisplayStyle,
    summary_key: Option<&str>,
) -> Option<ToolDisplayMeta> {
    Some(ToolDisplayMeta {
        icon: Some(icon.into()),
        label: Some(label.into()),
        label_i18n: Some(vec![I18nLabel {
            lang: "zh".into(),
            text: label_zh.into(),
        }]),
        running_label: Some(running.into()),
        running_label_i18n: Some(vec![I18nLabel {
            lang: "zh".into(),
            text: running_zh.into(),
        }]),
        style,
        tail_preview: false,
        summary_key: summary_key.map(str::to_string),
        location_key: None,
    })
}

pub(crate) async fn execute(request: &ToolExecuteRequest) -> Result<ToolExecuteResponse, String> {
    let done = match request.tool_name.as_str() {
        sub_agent::NAME => sub_agent::run(&request.agent_id, &request.arguments_json).await,
        sub_agents::NAME => sub_agents::run(&request.agent_id).await,
        audit::NAME => audit::run(&request.agent_id, &request.arguments_json).await,
        report::NAME => {
            if request.group.as_deref() != Some(crate::SUBAGENT_GROUP) {
                Err("only a sub-agent has a task to report".into())
            } else {
                report::run(&request.agent_id, &request.arguments_json).await
            }
        }
        other => return Err(format!("unknown subagents tool: {other}")),
    };
    let (content, is_error) = match done {
        Ok(value) => {
            let text = serde_json::to_string(&value).map_err(|err| err.to_string())?;
            (vec![ContentBlock::Text(text)], false)
        }
        Err(err) => (vec![ContentBlock::Text(err)], true),
    };
    Ok(ToolExecuteResponse {
        content_json: serde_json::to_string(&content).map_err(|err| err.to_string())?,
        is_error,
    })
}
