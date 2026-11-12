//! `sub_agents`: the sub-agents belonging to the caller.

use super::NoInput;
use crate::workspace::tools::{Context, json, once};
use crate::workspace::tools::{ToolEvent, TypedTool};
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubAgentsOutcome {
    pub sub_agents: Vec<SubAgentRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubAgentRow {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

pub(in crate::workspace::tools) struct SubAgents(pub Arc<Context>);

impl TypedTool for SubAgents {
    const NAME: &'static str = "sub_agents";
    const DESCRIPTION: &'static str = "列出这个 agent 已有的子 agent（`name` 和 `description`）。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let sub_agents = ride
                .agents()
                .await?
                .into_iter()
                .filter(|record| record.parent_id.as_deref() == Some(self.0.agent_id.as_str()))
                .map(|record| SubAgentRow {
                    name: record.name,
                    description: record.description,
                })
                .collect();
            json(&SubAgentsOutcome { sub_agents })
        })
    }
}
