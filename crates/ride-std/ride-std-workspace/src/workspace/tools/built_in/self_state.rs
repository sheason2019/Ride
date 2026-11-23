//! `persona`: an ordinary agent's own self. Every write goes into the
//! conversation document, so the state follows it: a rewind takes back what a
//! discarded answer wrote, and a fork carries what it can reach.

use crate::workspace::conversation::{AgentRuntime, Prompt};
use crate::workspace::ride::Ride;
use crate::workspace::tools::{Context, ToolEvent, TypedTool, json, once};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::stream::BoxStream;
use ride_std_core::types::{ContentBlock, ImageSource, Role};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PersonaInput {
    /// 你公开使用的名字。
    #[serde(default)]
    name: Option<String>,
    /// 公开的简短工作简介。
    #[serde(default)]
    description: Option<String>,
    /// 你想成为谁：身份、说话方式、看重的事、边界，以及你想和用户保持的关系。完整替换旧版本。
    #[serde(default)]
    text: Option<String>,
    /// 最近一条带图片的用户消息中的图片索引（从 0 开始），设为你的展示头像。
    #[serde(default)]
    avatar: Option<usize>,
    /// 一个 `asset:<相对路径>` 句柄：媒体流程生成或已有的头像文件，设为你的展示头像。
    #[serde(default)]
    avatar_asset: Option<String>,
}

pub(in crate::workspace::tools) struct Persona(pub Arc<Context>);

impl TypedTool for Persona {
    const NAME: &'static str = "persona";
    const DESCRIPTION: &'static str = "获取或更新你对自己的定义。`name`/`description` 是公开名字与\
        简介，`text` 是完整人设（身份、说话方式、价值观、边界、与用户的关系），`avatar`/\
        `avatar_asset` 用最近用户图片的索引或 `asset:<路径>` 设置展示头像（1:1 脸部特写）。传入\
        字段会更新，未传保持不变；返回当前资料、人设与头像。名字、简介和头像全局；人设随分支。";
    type Input = PersonaInput;

    fn execute(&self, input: PersonaInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let given = |field: Option<String>| {
                field
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
            };
            let ride = self.0.ride()?;
            let me = ride.agent(&self.0.agent_id).await?;
            let avatar = match (given(input.avatar_asset), input.avatar) {
                (None, None) => None,
                (Some(asset), None) => Some(ride.set_avatar(&self.0.agent_id, &asset).await?),
                (None, Some(index)) => {
                    let runtime = self.0.runtime().await?;
                    let picked = picked_images(&runtime, &[index]).await?;
                    let owner = self.0.owner().await?;
                    let asset = store_media(&ride, &owner, picked, "avatar")
                        .await?
                        .into_iter()
                        .next()
                        .ok_or("no image at that index")?;
                    Some(ride.set_avatar(&self.0.agent_id, &asset).await?)
                }
                (Some(_), Some(_)) => {
                    return Err("persona takes one of avatar or avatar_asset".into());
                }
            };
            if let Some(name) = given(input.name) {
                me.rename(&name).await?;
            }
            if let Some(description) = given(input.description) {
                me.set_description(&description).await?;
            }
            let persona = match given(input.text) {
                Some(text) => Some(ride.set_persona(&self.0.agent_id, &text).await?),
                None => None,
            };
            let record = me.record().await?;
            let current = match persona {
                Some(persona) => Some(persona),
                None => ride.agent_self(&self.0.agent_id).await?.persona,
            };
            json(&serde_json::json!({
                "name": record.name,
                "description": record.description,
                "persona": current,
                "avatar": avatar.or(record.avatar),
            }))
        })
    }
}

/// Writes picked data URLs into the owner's media directory, so cards and the
/// script hold handles instead of full images; a handle is kept as it is.
pub(super) async fn store_media(
    ride: &Ride,
    owner: &str,
    urls: Vec<String>,
    kind: &str,
) -> Result<Vec<String>, String> {
    let mut stored = Vec::with_capacity(urls.len());
    for url in urls {
        if url.starts_with("asset:") {
            stored.push(url);
            continue;
        }
        let Some((media_type, bytes)) = data_url(&url) else {
            stored.push(url);
            continue;
        };
        let ext = match media_type {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => {
                stored.push(url);
                continue;
            }
        };
        let folder = if kind == "avatar" {
            "avatars"
        } else {
            "attachments"
        };
        let relative = format!("{folder}/{}.{ext}", Uuid::new_v4());
        ride.media_write(owner, &relative, &bytes)
            .await
            .map_err(|err| err.to_string())?;
        stored.push(format!("asset:{relative}"));
    }
    Ok(stored)
}

/// The images `picks` names from the thread's latest message that carried
/// any, as stored.
pub(super) async fn picked_images(
    runtime: &AgentRuntime,
    picks: &[usize],
) -> Result<Vec<String>, String> {
    if picks.is_empty() {
        return Ok(Vec::new());
    }
    let images = latest_images(runtime).await?;
    if images.is_empty() {
        return Err("the user has not sent an image to attach".into());
    }
    picks
        .iter()
        .map(|&at| {
            images.get(at).cloned().ok_or_else(|| {
                format!(
                    "image index {at} is out of range: the latest image message has {} image(s)",
                    images.len()
                )
            })
        })
        .collect()
}

/// How far back a thread looks for the message that carried the images it is
/// asked to attach.
const LATEST_IMAGES_PAGE: u32 = 50;

/// The images of the most recent user message that carried any, as stored.
async fn latest_images(runtime: &AgentRuntime) -> Result<Vec<String>, String> {
    let page = runtime
        .history()
        .page(None, LATEST_IMAGES_PAGE)
        .await
        .map_err(|err| err.to_string())?;
    Ok(page
        .iter()
        .rev()
        .filter(|row| !row.extra().is_empty())
        .filter_map(|row| match &row.prompt {
            Prompt::Provider(prompt) if prompt.role == Role::User => Some(&prompt.content),
            _ => None,
        })
        .map(|content| content.iter().filter_map(image_url).collect::<Vec<_>>())
        .find(|images| !images.is_empty())
        .unwrap_or_default())
}

/// One image block as the URL a card keeps.
fn image_url(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Image {
            source: ImageSource::Base64 { media_type, data },
        } => Some(format!("data:{media_type};base64,{data}")),
        ContentBlock::Image {
            source: ImageSource::Url { url },
        } => Some(url.clone()),
        _ => None,
    }
}

/// The media type and bytes of a base64 data URL.
fn data_url(url: &str) -> Option<(&str, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    Some((media_type, STANDARD.decode(data).ok()?))
}
