//! `sub_agents`: the sub-agents below the caller, and how each stands.

use super::NoInput;
use super::audit::descends_from;
use crate::workspace::engine::Status;
use crate::workspace::tools::{Context, json, once};
use crate::workspace::tools::{ToolEvent, TypedTool};
use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubAgentsOutcome {
    pub sub_agents: Vec<SubAgentRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubAgentRow {
    pub name: String,
    pub status: Status,
    /// When it last did anything; none when it never has.
    pub seen_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

pub(in crate::workspace::tools) struct SubAgents(pub Arc<Context>);

impl TypedTool for SubAgents {
    const NAME: &'static str = "sub_agents";
    const DESCRIPTION: &'static str = "列出你的下级 agent（含孙辈）和它们此刻的状态：谁在跑、\
        谁闲着、谁停下了。`status`：`idle`、`answering`、`compacting`、`interrupted`、\
        `failed`（带原因）。`seen_at` 是最后一次活动的时刻，从没动过是 null。\
        它说过什么，用 `audit` 读它的历史。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let all = ride.agents().await?;
            let parents: HashMap<&str, Option<&str>> = all
                .iter()
                .map(|row| (row.id.as_str(), row.parent_id.as_deref()))
                .collect();
            let mut sub_agents = Vec::new();
            for record in &all {
                // The walk `audit` asks "is this mine" with, itself aside.
                if record.id == self.0.agent_id
                    || !descends_from(&self.0.agent_id, &record.id, &parents)
                {
                    continue;
                }
                let agent = ride.agent(&record.id).await?;
                sub_agents.push(SubAgentRow {
                    name: record.name.clone(),
                    status: agent.status(),
                    seen_at: agent.last_active().await?,
                    description: record.description.clone(),
                });
            }
            json(&SubAgentsOutcome { sub_agents })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of a sub-agent at rest, running, and broken: the status the
    /// runtime holds is what the model reads back, and a sub-agent that was
    /// never active says none rather than a date.
    #[test]
    fn a_row_says_how_the_sub_agent_stands() {
        let row = |status: Status| SubAgentRow {
            name: "scout".into(),
            status,
            seen_at: None,
            description: Some("looks around".into()),
        };
        let idle = serde_json::to_value(row(Status::Idle)).expect("a row");
        assert_eq!(idle["status"], "idle");
        assert!(idle["seen_at"].is_null(), "never active is null");
        assert_eq!(idle["description"], "looks around");
        let answering = serde_json::to_value(row(Status::Answering)).expect("a row");
        assert_eq!(answering["status"], "answering");
        let failed = serde_json::to_value(row(Status::Failed("no credit".into()))).expect("a row");
        assert_eq!(failed["status"], serde_json::json!({"failed": "no credit"}));
    }
}
