//! `sub_agents`: the sub-agents below the caller and how each stands.

use super::display;
use ride_std_conversation::wit::ride::std_provider::types::{ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const NAME: &str = "sub_agents";

pub(super) const DESCRIPTION: &str = "列出你的下级 agent（含孙辈）和它们此刻的状态：谁在跑、\
    谁闲着、谁停下了。`status`：`idle`、`answering`、`compacting`、`interrupted`、\
    `failed`（带原因）。`seen_at` 是最后一次活动的时刻，从没动过是 null。\
    它说过什么，用 `audit` 读它的历史。";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SubAgentsInput {}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema::Schema::Object(schemars::schema_for!(SubAgentsInput).schema);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display("list-agents", ToolDisplayStyle::Code),
    }
}

pub(super) async fn run(agent_id: &str) -> Result<Value, String> {
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let rows = workspace
        .descendants(agent_id)
        .await
        .map_err(|err| err.to_string())?;
    Ok(json!({ "sub_agents": rows }))
}
