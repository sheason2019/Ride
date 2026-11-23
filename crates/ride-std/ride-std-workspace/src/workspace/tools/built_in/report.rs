//! `report`: a sub-agent tells the top-level agent what its task has come
//! to. Every report wakes it as a message from the sub-agent, and the client
//! shows the report in the conversation.

use crate::workspace::conversation::InboxItem;
use crate::workspace::tools::{Context, ToolEvent, TypedTool, once};
use futures::stream::BoxStream;
use ride_std_core::types::ContentBlock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct ReportInput {
    pub text: String,
}

pub(in crate::workspace::tools) struct Report(pub Arc<Context>);

impl TypedTool for Report {
    const NAME: &'static str = "report";
    const DESCRIPTION: &'static str = "向分配任务的顶级 agent 汇报进展或结果。一个任务可以汇报多次；\
        每条汇报都会立即送达，并显示在用户界面中。汇报 `text` 写给 agent 看，写清楚做成了什么、\
        还需要什么。";
    type Input = ReportInput;

    fn execute(&self, input: ReportInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            if !self.0.subagent {
                return Err("only a sub-agent has a task to report".into());
            }
            let text = input.text.trim();
            if text.is_empty() {
                return Err("a report needs some text".into());
            }
            let ride = self.0.ride()?;
            let me = self.0.me().await?;
            let top = self.0.top_agent().await?;
            let mut extra = ride_std_core::types::Extra::new();
            extra.insert(
                "source".into(),
                serde_json::Value::String(format!("agent:{}", me.name)),
            );
            extra.insert("kind".into(), serde_json::Value::String("report".into()));
            let Some((content, extra)) = crate::onion::ingest_prompt(
                &top,
                uuid::Uuid::new_v4().to_string(),
                vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                extra,
            )
            .await?
            else {
                return Err("the report was refused by an onion policy".into());
            };
            ride.agent(&top)
                .await?
                .send(InboxItem::Prompt(content), extra)
                .await?;
            Ok(vec![ContentBlock::Text {
                text: "已汇报。".into(),
            }])
        })
    }
}
