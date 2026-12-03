//! The workspace's half of the tool chain, and the channels its own tools need.
//!
//! The turn loop and the documents are `ride-std-agent`'s now, so what is left
//! here is the workspace's answer to a tool call: `sub_agent`, `sub_agents`,
//! `audit` and `report`, which reach a parent, a child and their histories
//! through the agent channel. A swap can leave one of those calls in flight, so
//! the reply rides on its own channel and names the id it answers.

use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::ToolExecuteFrame;

/// Whether `name` is one of this module's tools: the last listener on the tool
/// chain only steps in for a call nobody else answered.
pub(crate) fn owns(name: &str) -> bool {
    crate::workspace::tools::owns(name)
}

/// The catalog with this module's own tools in it: what the agent's loop asks
/// for before a run, on `ride-std::ext::tool-catalog`. A bundle has already
/// added its own when this runs, and the dispatch module adds the machine tools
/// on the same chain.
pub(crate) async fn tool_catalog(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .unwrap_or_default();
    let mut frame: crate::ride::std_workspace::ext::ToolCatalogFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    for spec in crate::workspace::tools::specs(frame.subagent) {
        if !frame.specs.iter().any(|held| held.name == spec.name) {
            frame.specs.push(spec);
        }
    }
    let bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

/// The last listener on `ride-std::ext::tool-execute`: every bundle has had its
/// turn by the time this runs, so the chain holds either the answered result or
/// the untouched request frame. A call nobody owned is either one of this
/// module's own tools — `sub_agent`, `sub_agents`, `audit`, `report` — which run
/// here, or an `unknown tool: <name>` error.
pub(crate) async fn tool_execute(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .unwrap_or_default();
    let mut outcome: ToolExecuteFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    if !outcome.handled {
        if owns(&outcome.tool_name) {
            crate::workspace::tools::execute(&mut outcome).await?;
        } else {
            let (content_json, is_error) =
                outcome_error(format!("unknown tool: {}", outcome.tool_name));
            outcome.content_json = content_json;
            outcome.is_error = is_error;
        }
    }
    let bytes = serde_json::to_vec(&outcome).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

/// How the tool chain's last listener answers a call no extension or workspace
/// tool owned: one text block carrying `unknown tool: <name>`, marked as an
/// error.
pub(crate) fn outcome_error(message: String) -> (String, bool) {
    let content = vec![ContentBlock::Text(message)];
    (
        serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        true,
    )
}

/// Where a watched sub-agent's ending is posted back: the parent that assigned
/// the task, not a top-level owner the task may not have come from.
pub(crate) async fn watch_finish(frame: &[u8]) {
    use crate::workspace::tools::Finish;
    let Ok(finish) = serde_json::from_slice::<Finish>(frame) else {
        return;
    };
    let Ok(ride) = crate::server::workspace() else {
        return;
    };
    // Where the notice goes and who it is from are both this side's to say:
    // the tree is `relations.json`, and the name is the agent's own row.
    let Some(parent) = ride.relations.parent_of(&finish.agent_id).await else {
        return;
    };
    let Ok(row) = crate::agent_api::record(&ride, &finish.agent_id).await else {
        return;
    };
    let line = crate::workspace::tools::ended_line(&finish, &row.name);
    let mut extra = crate::doc::Extra::new();
    // The notice is a report from the sub-agent that finished, not from the
    // parent that assigned the task: the UI and the compaction facts read the
    // name from this field.
    extra.insert(
        "source".into(),
        serde_json::Value::String(format!("agent:{}", row.name)),
    );
    extra.insert("kind".into(), serde_json::Value::String("report".into()));
    let _ =
        crate::agent_api::post(&ride, &parent, vec![ContentBlock::Text(line)], extra, true).await;
}
