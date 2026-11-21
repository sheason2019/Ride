//! The built-in tools: the agent's own self and its history, handing work to
//! sub-agents, and reporting back from one.

mod audit;
mod report;
mod self_state;
mod sub_agent;
mod sub_agents;

pub(crate) use sub_agent::spawn_report_on_finish;

use super::Context;
use crate::workspace::tools::Tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct NoInput {}

/// The built-in tools, made for the caller `context` names. Every agent gets
/// the common ones; a person's own agent also gets its self.
pub(super) fn tools(context: Context) -> Vec<Box<dyn Tool>> {
    let personal = !context.subagent;
    let context = Arc::new(context);
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(sub_agent::SubAgent(context.clone())),
        Box::new(sub_agents::SubAgents(context.clone())),
        Box::new(audit::Audit(context.clone())),
    ];
    if personal {
        tools.push(Box::new(self_state::Persona(context.clone())));
    }
    if context.subagent {
        tools.push(Box::new(report::Report(context.clone())));
    }
    tools
}
