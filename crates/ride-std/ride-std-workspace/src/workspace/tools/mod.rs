//! The workspace's own tools. They run beside the agents they act on, so a
//! delegation reaches its sub-agent, its history and its parent through the
//! workspace directly — no bus round trip and no watcher installed too late.

mod audit;
mod report;
mod sub_agent;
mod sub_agents;

use crate::ride::std_protocol::ext::ToolExecuteFrame;
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
};

/// The four tools, offered to every agent but `report`, which only a sub-agent
/// has a task to make about its parent.
pub(crate) fn specs(subagent: bool) -> Vec<ToolSpec> {
    let mut all = vec![sub_agent::spec(), sub_agents::spec(), audit::spec()];
    if subagent {
        all.push(report::spec());
    }
    all
}

/// Whether `name` is one of this module's tools: the last listener on the
/// tool chain only steps in for a call nobody else answered.
pub(crate) fn owns(name: &str) -> bool {
    matches!(
        name,
        sub_agent::NAME | sub_agents::NAME | audit::NAME | report::NAME
    )
}

/// The shared display fields, filled once for every tool the workspace owns.
/// The generated record carries no `Default`, so build it here.
pub(crate) fn display(verb: &str, style: ToolDisplayStyle) -> Option<ToolDisplayMeta> {
    Some(ToolDisplayMeta {
        verb: Some(verb.into()),
        style,
        tail_preview: false,
        summary_key: None,
        location_key: None,
    })
}

/// Run the named tool and fill the frame with what it answered. A refusal is
/// a text answer marked as an error, exactly as the tool chain expects.
pub(crate) async fn execute(frame: &mut ToolExecuteFrame) -> Result<(), String> {
    let done = match frame.tool_name.as_str() {
        sub_agent::NAME => {
            let input: sub_agent::SubAgentInput = serde_json::from_str(&frame.arguments_json)
                .map_err(|err| format!("invalid sub_agent arguments: {err}"))?;
            sub_agent::run(&frame.agent_id, input).await
        }
        sub_agents::NAME => sub_agents::run(&frame.agent_id).await,
        audit::NAME => {
            let input: audit::AuditInput = serde_json::from_str(&frame.arguments_json)
                .map_err(|err| format!("invalid audit arguments: {err}"))?;
            audit::run(&frame.agent_id, input).await
        }
        report::NAME => {
            if !frame.subagent {
                Err("only a sub-agent has a task to report".into())
            } else {
                let input: report::ReportInput = serde_json::from_str(&frame.arguments_json)
                    .map_err(|err| format!("invalid report arguments: {err}"))?;
                report::run(&frame.agent_id, input).await
            }
        }
        other => return Err(format!("unknown workspace tool: {other}")),
    };
    match done {
        Ok(value) => {
            let text = serde_json::to_string(&value).map_err(|err| err.to_string())?;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(text)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
        Err(err) => {
            frame.is_error = true;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(err)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
    }
    Ok(())
}
