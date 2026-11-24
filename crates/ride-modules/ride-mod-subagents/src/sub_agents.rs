//! `sub_agents`: the sub-agents below the caller and how each stands. Moved
//! from `workspace/tools/built_in/sub_agents.rs`.

use ride_std_core::types::{ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const NAME: &str = "sub_agents";

pub(crate) const DESCRIPTION: &str = "列出你的下级 agent（含孙辈）和它们此刻的状态：谁在跑、\
    谁闲着、谁停下了。`status`：`idle`、`answering`、`compacting`、`interrupted`、\
    `failed`（带原因）。`seen_at` 是最后一次活动的时刻，从没动过是 null。\
    它说过什么，用 `audit` 读它的历史。";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubAgentsInput {}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema: schemars::schema::Schema::Object(
            schemars::schema_for!(SubAgentsInput).schema,
        ),
        display: Some(ToolDisplayMeta {
            verb: Some("list-agents".into()),
            style: ToolDisplayStyle::Code,
            ..ToolDisplayMeta::default()
        }),
    }
}

pub(crate) async fn run(agent_id: &str) -> Result<Value, String> {
    let rows = crate::ops(ride_std_core::types::AgentOpsRequest::ListDescendants {
        agent_id: agent_id.to_string(),
    })
    .await?
    .unwrap_or(json!([]));
    Ok(json!({ "sub_agents": rows }))
}
