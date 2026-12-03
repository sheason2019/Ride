//! The workspace's own tools. They reach an agent, its history and its parent
//! through `ride-std::agent::api` — the module that owns all three — and are
//! the last listener on the tool chain, so a call nobody else answered is
//! either one of these or an `unknown tool` error.

mod audit;
mod report;
mod sub_agent;
mod sub_agents;

use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::std_workspace::ext::ToolExecuteFrame;

/// The callback a watched sub-agent's ending arrives on.
pub(crate) use report::Finish;
pub(crate) use report::ended_line;

/// Whether `name` is one of this module's tools.
pub(crate) fn owns(name: &str) -> bool {
    matches!(
        name,
        sub_agent::NAME | sub_agents::NAME | audit::NAME | report::NAME
    )
}

/// The specs this module offers to one turn: `report` only to a sub-agent,
/// which has a task to make about its parent.
pub(crate) fn specs(subagent: bool) -> Vec<ToolSpec> {
    let mut all = vec![sub_agent::spec(), sub_agents::spec(), audit::spec()];
    if subagent {
        all.push(report::spec());
    }
    all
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

/// Run the named tool and fill the frame with what it answered. A refusal is a
/// text answer marked as an error, exactly as the tool chain expects.
pub(crate) async fn execute(frame: &mut ToolExecuteFrame) -> Result<(), String> {
    let done = match frame.tool_name.as_str() {
        sub_agent::NAME => sub_agent::run(&frame.agent_id, &frame.arguments_json).await,
        sub_agents::NAME => sub_agents::run(&frame.agent_id).await,
        audit::NAME => audit::run(&frame.agent_id, &frame.arguments_json).await,
        report::NAME => {
            if !frame.subagent {
                Err("only a sub-agent has a task to report".into())
            } else {
                report::run(&frame.agent_id, &frame.arguments_json).await
            }
        }
        other => return Err(format!("unknown workspace tool: {other}")),
    };
    match done {
        Ok(value) => {
            let text = serde_json::to_string(&value).map_err(|err| err.to_string())?;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(text)])
                .map_err(|err| err.to_string())?;
        }
        Err(err) => {
            frame.is_error = true;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(err)])
                .map_err(|err| err.to_string())?;
        }
    }
    frame.handled = true;
    Ok(())
}
