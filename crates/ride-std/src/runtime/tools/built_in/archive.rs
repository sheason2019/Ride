//! `archive_story`: a Narrator save marking its playthrough finished.

use super::NoInput;
use crate::runtime::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use std::sync::Arc;

pub(in crate::runtime::tools) struct ArchiveStory(pub Arc<Context>);

impl TypedTool for ArchiveStory {
    const NAME: &'static str = "archive_story";
    const DESCRIPTION: &'static str = "当剧情已经走到结局时，结束这个存档。请在写出收尾旁白的\
        同一轮调用它；只写结局会让存档一直处于未结束状态。结束后存档仍可阅读，玩家直接发来\
        消息即可让它继续。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            self.0
                .ride()?
                .narrator(&self.0.agent_id)
                .await?
                .set_archived(true)
                .await?;
            json(&serde_json::json!({"archived": true}))
        })
    }
}
