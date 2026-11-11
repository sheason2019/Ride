//! `instructions`: read the Story's script and outline.

use super::NoInput;
use crate::runtime::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use std::sync::Arc;

pub(in crate::runtime::tools) struct Instructions(pub Arc<Context>);

impl TypedTool for Instructions {
    const NAME: &'static str = "instructions";
    const DESCRIPTION: &'static str = "读取这个 Story 的剧本、大纲和参考图。剧本在发布后不可修改。\
        每张参考图给出 `asset:<相对路径>` 句柄（`cast` 可作为 `avatar_asset` 接受）和可交给 `read` \
        打开的绝对 `path`。剧本不在你的提示词中；请在第一次任务开始前、开场前和压缩之后读取。";
    type Input = NoInput;

    fn execute(&self, _input: NoInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let narrator = self.0.me().await?;
            let story_id = narrator
                .story_id
                .as_deref()
                .ok_or("this agent plays no Story")?;
            let ride = self.0.ride()?;
            let story = ride.story_record(story_id).await?;
            let mut references = Vec::with_capacity(story.attachments.0.len());
            for (index, url) in story.attachments.0.iter().enumerate() {
                let asset = url
                    .strip_prefix("asset:")
                    .map(|_| serde_json::Value::String(url.clone()))
                    .unwrap_or(serde_json::Value::Null);
                let path = match url.strip_prefix("asset:") {
                    Some(relative) => ride
                        .media_find(story_id, relative)
                        .await
                        .ok()
                        .map(|path| serde_json::Value::String(path.to_string_lossy().into())),
                    None => None,
                };
                references
                    .push(serde_json::json!({ "index": index, "asset": asset, "path": path }));
            }
            json(&serde_json::json!({
                "name": story.name,
                "description": story.description,
                "published": story.published_at.is_some(),
                "references": references,
            }))
        })
    }
}
