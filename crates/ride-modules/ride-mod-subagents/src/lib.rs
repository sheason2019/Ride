//! The sub-agent extension: full tool schemas and real delegation, with zero
//! dangerous permissions. Every document/file operation goes through the
//! core's controlled agent-ops API.

mod audit;
mod report;
mod sub_agent;
mod sub_agents;

use crate::ride::std_protocol::ext::{
    AgentOpsRequest, AgentOpsResponse, CompactionFactsFrame, InstructionFrame, InstructionSection,
    ToolCatalogFrame, ToolExecuteFrame,
};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle};
use serde_json::Value;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../../ride-std/wit/protocol.wit", "../../ride-std/wit/wasi/clocks.wit", "wit"],
    world: "ride:mod-subagents/subagents-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct SubagentsComponent;

const FINISH_CHANNEL: &str = "ride-mod-subagents::finish";

/// The four shared display fields, filled once for every tool this bundle
/// exposes. The generated record carries no `Default`, so build it here.
pub(crate) fn display(verb: &str, style: ToolDisplayStyle) -> Option<ToolDisplayMeta> {
    Some(ToolDisplayMeta {
        verb: Some(verb.into()),
        style,
        tail_preview: false,
        summary_key: None,
        location_key: None,
    })
}

impl exports::ride::kernel::ride_network_guest::Guest for SubagentsComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::instruction" => instruction(ctx).await,
            "ride-std::ext::tool-catalog" => catalog(ctx).await,
            "ride-std::ext::tool-execute" => execute(ctx).await,
            "ride-std::ext::compaction-facts" => facts(ctx).await,
            FINISH_CHANNEL => finish(ctx).await,
            other => Err(format!("ride-mod-subagents does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for SubagentsComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(SubagentsComponent);

/// One controlled request/response over `CORE_AGENT_OPS`.
async fn ops(request: AgentOpsRequest) -> Result<Option<Value>, String> {
    let channel = "ride-std::core::agent-ops";
    let frame = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ctx.set_value("frame", &frame);
    crate::ride::kernel::ride_network_host::emit(channel.to_string(), &ctx).await?;
    let onion_wire = ctx
        .get_value("response")
        .ok_or_else(|| format!("channel `{channel}` wrote no response"))?;
    let answer: AgentOpsResponse =
        serde_json::from_slice(&onion_wire).map_err(|err| err.to_string())?;
    match answer.value_json {
        Some(text) => Ok(Some(
            serde_json::from_str(&text).map_err(|err| err.to_string())?,
        )),
        None => Ok(None),
    }
}

async fn profile(agent_id: &str) -> Result<Value, String> {
    ops(AgentOpsRequest::AgentProfileGet(agent_id.to_string()))
        .await?
        .ok_or_else(|| "agent not found".to_string())
}

async fn instruction(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let onion_wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: InstructionFrame =
        serde_json::from_slice(&onion_wire).map_err(|err| err.to_string())?;
    frame.sections.push(InstructionSection {
        id: "subagents".into(),
        priority: 20,
        content: "你可以用 `sub_agent` 把任务交给独立上下文的子 agent，用 `sub_agents` 查看它们。子 agent 用 `report` 向你汇报。".into(),
    });
    let out_wire = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_wire.as_slice());
    Ok(())
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let onion_wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&onion_wire).map_err(|err| err.to_string())?;
    frame.specs.push(sub_agent::spec());
    frame.specs.push(sub_agents::spec());
    frame.specs.push(audit::spec());
    if frame.subagent {
        frame.specs.push(report::spec());
    }
    let out_wire = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_wire.as_slice());
    Ok(())
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let mut frame: ToolExecuteFrame =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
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
        _ => return ctx.next().await,
    };
    match done {
        Ok(value) => {
            let text = serde_json::to_string(&value).map_err(|e| e.to_string())?;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(text)])
                .map_err(|e| e.to_string())?;
            frame.handled = true;
        }
        Err(err) => {
            frame.is_error = true;
            frame.content_json =
                serde_json::to_string(&vec![ContentBlock::Text(err)]).map_err(|e| e.to_string())?;
            frame.handled = true;
        }
    }
    let bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn facts(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let onion_wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: CompactionFactsFrame =
        serde_json::from_slice(&onion_wire).map_err(|err| err.to_string())?;
    let agents = frame
        .entries
        .iter()
        .flat_map(|prompt| {
            prompt.content.iter().filter_map(|block| match block {
                ContentBlock::ToolCall(call) => Some(call),
                _ => None,
            })
        })
        .filter(|call| call.name == "sub_agent" || call.name == "report")
        .count();
    if agents > 0 {
        frame
            .facts
            .push(format!("本次对话委派了 {agents} 次子 agent 任务。"));
    }
    let out_wire = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_wire.as_slice());
    Ok(())
}

/// The callback from `WatchSubAgentFinish`: turn it into a report line to the
/// top-level owner, exactly as the old `spawn_report_on_finish` did.
async fn finish(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let event: Value = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let child = event.get("agent_id").and_then(Value::as_str).unwrap_or("");
    let status = event
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("failed");
    let answer = event.get("answer").and_then(Value::as_str);
    let error = event.get("error").and_then(Value::as_str);
    report::post_finish(child, status, answer, error).await?;
    Ok(())
}
