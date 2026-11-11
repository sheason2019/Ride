//! `story`: a general agent writing a Story draft and publishing it.

use crate::runtime::store::model::stories;
use crate::runtime::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StoryAction {
    /// Create or update this agent's current draft.
    Write,
    /// Read a draft or a published Story.
    Read,
    /// Freeze the draft and publish it as a Story.
    Publish,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StoryInput {
    action: StoryAction,
    /// Story id；省略时使用这个 Agent 最新的一份草稿。
    #[serde(default)]
    story_id: Option<String>,
    /// Story 名称；新建草稿时省略会生成一个。
    #[serde(default)]
    name: Option<String>,
    /// 剧本与大纲正文。
    #[serde(default)]
    description: Option<String>,
    /// 用户最近一条消息中图片的从 0 开始的索引，会作为 Story 参考图。
    #[serde(default)]
    attachments: Vec<usize>,
}

pub(in crate::runtime::tools) struct Story(pub Arc<Context>);

impl TypedTool for Story {
    const NAME: &'static str = "story";
    const DESCRIPTION: &'static str = "编写并发布一个 Story。`write` 维护这个 Agent 的 Story 草稿，\
        `read` 读取草稿或已发布 Story，`publish` 冻结草稿并发布。Story 在 `publish` 之后不可修改；\
        需要改就另写一份草稿。Story 应包含世界、规则、语气、角色、计划弧线和结束条件；用户发来的\
        参考图可以用 `attachments` 附上。发布后由用户在 Story 档案的 Saves 页创建存档开始游玩。";
    type Input = StoryInput;

    fn execute(&self, input: StoryInput) -> BoxStream<'_, ToolEvent> {
        once(async move { run(&self.0, input).await })
    }
}

async fn run(context: &Context, input: StoryInput) -> crate::agent::Answer {
    let ride = context.ride()?;
    let author = context.agent_id.clone();
    match input.action {
        StoryAction::Write => {
            let existing = match input.story_id.as_deref() {
                Some(id) => Some(ride.story_record(id).await.map_err(|err| err.to_string())?),
                None => ride
                    .current_story_draft(&author)
                    .await
                    .map_err(|err| err.to_string())?,
            };
            let story = match existing {
                Some(story) => {
                    let added = references(context, &ride, &story.id, &input.attachments).await?;
                    ride.update_story_draft(
                        &story.id,
                        &author,
                        input.name.as_deref(),
                        input.description.as_deref(),
                        added,
                    )
                    .await
                    .map_err(|err| err.to_string())?
                }
                None => {
                    let name = input
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(generated_name);
                    let story = ride
                        .create_story_draft(
                            &author,
                            &name,
                            input.description.as_deref(),
                            Default::default(),
                        )
                        .await
                        .map_err(|err| err.to_string())?;
                    let added = references(context, &ride, &story.id, &input.attachments).await?;
                    if added.is_empty() {
                        story
                    } else {
                        ride.update_story_draft(&story.id, &author, None, None, added)
                            .await
                            .map_err(|err| err.to_string())?
                    }
                }
            };
            json(&summary(&story))
        }
        StoryAction::Read => {
            let story = story_or_draft(context, &ride, input.story_id.as_deref()).await?;
            json(&serde_json::json!({
                "story_id": story.id,
                "name": story.name,
                "description": story.description,
                "published": story.published_at.is_some(),
                "attachments": story.attachments.0,
            }))
        }
        StoryAction::Publish => {
            let story = story_or_draft(context, &ride, input.story_id.as_deref()).await?;
            let story = if story.published_at.is_some() {
                story
            } else {
                ride.publish_story(&story.id, &author)
                    .await
                    .map_err(|err| err.to_string())?
            };
            json(&summary(&story))
        }
    }
}

async fn story_or_draft(
    context: &Context,
    ride: &crate::runtime::ride::Ride,
    story_id: Option<&str>,
) -> Result<stories::Model, String> {
    match story_id {
        Some(id) => ride.story_record(id).await.map_err(|err| err.to_string()),
        None => ride
            .current_story_draft(&context.agent_id)
            .await
            .map_err(|err| err.to_string())?
            .ok_or_else(|| "this agent has no Story draft; use `write` first".into()),
    }
}

async fn references(
    context: &Context,
    ride: &crate::runtime::ride::Ride,
    owner: &str,
    picks: &[usize],
) -> Result<Vec<String>, String> {
    if picks.is_empty() {
        return Ok(Vec::new());
    }
    let runtime = context.runtime().await.map_err(|err| err.to_string())?;
    let urls = super::characters::picked_images(&runtime, picks).await?;
    super::characters::store_media(ride, owner, urls, "reference").await
}

fn summary(story: &stories::Model) -> serde_json::Value {
    serde_json::json!({
        "story_id": story.id,
        "name": story.name,
        "published": story.published_at.is_some(),
        "attachments": story.attachments.0.len(),
    })
}

fn generated_name() -> String {
    let id = Uuid::new_v4().simple().to_string();
    format!("story-{}", &id[..6])
}
