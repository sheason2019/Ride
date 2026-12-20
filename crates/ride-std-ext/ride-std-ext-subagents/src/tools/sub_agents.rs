//! `sub_agents`: the sub-agents below the caller and how each stands.

use super::display;
use crate::api;
use crate::ride::std_provider::types::{ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const NAME: &str = "sub_agents";

pub(super) const DESCRIPTION: &str = "列出你的下级 agent（含孙辈）和它们此刻的状态：谁在跑、\
    谁闲着、谁停下了。`status`：`idle`、`answering`、`compacting`、`interrupted`、\
    `failed`（带原因）。它说过什么，用 `audit` 读它的历史。";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SubAgentsInput {}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema_for!(SubAgentsInput);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display(
            "users",
            "Listed sub-agents",
            "查看了子任务",
            "Listing sub-agents",
            "正在查看子任务",
            ToolDisplayStyle::Code,
            None,
        ),
    }
}

pub(super) async fn run(agent_id: &str) -> Result<Value, String> {
    let rows = api::descendants(agent_id).await?;
    Ok(json!({ "sub_agents": rows }))
}
