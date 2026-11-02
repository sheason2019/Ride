//! Read a save's cast and its reference images; the Narrator also manages it.
use crate::agent_runtime::{AgentRuntime, Prompt};
use crate::ride::logs::LogSource;
use crate::tools::{Context, ToolEvent, TypedTool, json, once};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::stream::BoxStream;
use ride_ai::{ContentBlock, ImageSource, Role};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct CharactersInput {
    #[serde(default)]
    pub character_id: Option<String>,
    #[serde(default)]
    pub attachment: Option<usize>,
}

pub(in crate::tools) struct Casts(pub Arc<Context>);

impl TypedTool for Casts {
    const NAME: &'static str = "casts";
    const DESCRIPTION: &'static str = "读取这个存档的演员表（id、姓名、人设、头像句柄和附件句柄）。\
        要查看某张参考图，请提供 character_id 及其从 0 开始的附件索引。读取永远不会改动角色卡。";
    type Input = CharactersInput;

    fn execute(&self, input: CharactersInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let cast = self.0.ride()?.narrator_characters(&self.0.agent_id).await?;
            if let Some(index) = input.attachment {
                if !self.0.vision {
                    return Err("this Story model does not support image input".into());
                }
                let id = input
                    .character_id
                    .ok_or("character_id is required for an attachment")?;
                let card = cast
                    .iter()
                    .find(|c| c.id == id)
                    .ok_or("character is not bound to this save")?;
                let url = card
                    .attachments
                    .0
                    .get(index)
                    .ok_or("attachment index is out of range")?;
                let source = image_source_for(&self.0, url).await?;
                return Ok(vec![
                    ContentBlock::Text {
                        text: format!("{} — reference attachment {index}", card.name),
                    },
                    ContentBlock::Image { source },
                ]);
            }
            if let Some(id) = &input.character_id
                && !cast.iter().any(|c| &c.id == id)
            {
                return Err("character is not bound to this save".into());
            }
            json(
                &cast
                    .iter()
                    .filter(|c| input.character_id.as_ref().is_none_or(|id| &c.id == id))
                    .map(card_json)
                    .collect::<Vec<_>>(),
            )
        })
    }
}

/// A card as the model reads it.
fn card_json(card: &crate::store::model::characters::Model) -> serde_json::Value {
    serde_json::json!({
        "id": card.id,
        "name": card.name,
        "persona": card.persona,
        "has_avatar": card.avatar.is_some(),
        "avatar": card.avatar,
        "attachments": card.attachments.0,
    })
}

/// 演员表工具执行的操作。
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CastAction {
    Create,
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct CastInput {
    pub action: CastAction,
    /// 要更新或删除的角色卡。
    #[serde(default)]
    pub character_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// 角色是谁、长什么样：外貌、举止和欲望。这是后续插画使用的标准视觉描述。
    #[serde(default)]
    pub persona: Option<String>,
    /// 最近一条用户消息中图片的从 0 开始的索引：该图片会成为角色卡的头像。角色卡以小方形显示，
    /// 所以请用以脸为主的 1:1 头像，而不是全身或场景插画。
    #[serde(default)]
    pub avatar: Option<usize>,
    /// 一个 `asset:<相对路径>` 句柄——剧本参考图或生成的头像：该图片会成为角色卡的头像。已有资源请用它
    /// 代替 `avatar`。角色卡以小方形显示，所以请用以脸为主的 1:1 头像，而不是全身或场景插画。
    #[serde(default)]
    pub avatar_asset: Option<String>,
    /// 最近一条带图片的用户消息中图片的从 0 开始的索引：这些图片会加入角色卡的参考图。
    #[serde(default)]
    pub attachments: Vec<usize>,
}

/// The Narrator's write side of the cast. Media comes from the user's
/// messages.
pub(in crate::tools) struct Cast(pub Arc<Context>);

impl TypedTool for Cast {
    const NAME: &'static str = "cast";
    const DESCRIPTION: &'static str = "管理这个存档的演员表。`create` 用姓名和人设新增一张角色卡；\
        请把人设写成角色是谁、长什么样，因为后续插画依赖它作为标准视觉描述。`update` 替换 \
        character_id 的姓名和/或人设，所以请传入你想保留的完整人设；`delete` 删除该角色。角色只属于\
        这个存档。`avatar` 从最近一条用户消息中挑一张图片作为角色卡头像；`avatar_asset` 则接受一个\
        `asset:<相对路径>` 句柄（剧本参考图或生成的头像）。角色卡以一个小方形展示头像，所以请用以脸为主的 1:1 \
        头像，而不是全身或场景插画。`attachments` 列出这些图片中从 0 开始的索引，把它们加为角色卡的\
        参考图。";
    type Input = CastInput;

    fn execute(&self, input: CastInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let narrator = &self.0.agent_id;
            match input.action {
                CastAction::Create => {
                    let name = input.name.as_deref().map(str::trim).unwrap_or_default();
                    if name.is_empty() {
                        return Err("create needs a character name".into());
                    }
                    let owner = self.0.owner().await?;
                    let picked = self.picked(&input.attachments).await?;
                    let picked = store_media(&ride, &owner, picked, "design").await?;
                    let avatar = match self.avatar_asset(&ride, &owner, input.avatar_asset).await? {
                        Some(handle) => Some(handle),
                        None => match self.avatar(input.avatar).await? {
                            Some(url) => {
                                store_media(&ride, &owner, vec![url], "avatar").await?.pop()
                            }
                            None => None,
                        },
                    };
                    let card = ride
                        .cast_create(
                            narrator,
                            name,
                            input.persona.as_deref(),
                            avatar.as_deref(),
                            picked,
                            LogSource::Narrator,
                        )
                        .await?;
                    json(&card_json(&card))
                }
                CastAction::Update => {
                    let id = input
                        .character_id
                        .as_deref()
                        .ok_or("update needs character_id")?;
                    if input.name.is_none()
                        && input.persona.is_none()
                        && input.avatar.is_none()
                        && input.avatar_asset.is_none()
                        && input.attachments.is_empty()
                    {
                        return Err(
                            "update needs a name, a persona, an avatar, or attachments".into()
                        );
                    }
                    let owner = self.0.owner().await?;
                    let avatar = match self.avatar_asset(&ride, &owner, input.avatar_asset).await? {
                        Some(handle) => Some(handle),
                        None => match self.avatar(input.avatar).await? {
                            Some(url) => {
                                store_media(&ride, &owner, vec![url], "avatar").await?.pop()
                            }
                            None => None,
                        },
                    };
                    let attachments = {
                        let picked = self.picked(&input.attachments).await?;
                        let picked = store_media(&ride, &owner, picked, "design").await?;
                        if picked.is_empty() {
                            None
                        } else {
                            let mut urls = ride.character(narrator, id).await?.attachments.0;
                            for url in picked {
                                if !urls.contains(&url) {
                                    urls.push(url);
                                }
                            }
                            Some(urls)
                        }
                    };
                    let card = ride
                        .cast_update(
                            narrator,
                            id,
                            input.name.as_deref(),
                            input.persona.as_deref(),
                            avatar.as_deref(),
                            attachments,
                            LogSource::Narrator,
                        )
                        .await?;
                    json(&card_json(&card))
                }
                CastAction::Delete => {
                    let id = input
                        .character_id
                        .as_deref()
                        .ok_or("delete needs character_id")?;
                    ride.cast_delete(narrator, id, LogSource::Narrator).await?;
                    json(&serde_json::json!({"deleted": id}))
                }
            }
        })
    }
}

impl Cast {
    /// The image `at` names as an avatar, from the most recent message the
    /// user sent images with.
    async fn avatar(&self, at: Option<usize>) -> Result<Option<String>, String> {
        let Some(at) = at else {
            return Ok(None);
        };
        Ok(self.picked(&[at]).await?.into_iter().next())
    }

    /// An `asset:` handle for a file in this save's media directory, checked
    /// to exist.
    async fn avatar_asset(
        &self,
        ride: &crate::ride::Ride,
        owner: &str,
        handle: Option<String>,
    ) -> Result<Option<String>, String> {
        let Some(handle) = handle else {
            return Ok(None);
        };
        let Some(relative) = handle.strip_prefix("asset:") else {
            return Err("avatar_asset needs an `asset:<path>` handle".into());
        };
        let path = ride
            .media_find(owner, relative)
            .await
            .map_err(|err| err.to_string())?;
        tokio::fs::metadata(path)
            .await
            .map_err(|err| format!("{handle}: {err}"))?;
        Ok(Some(handle))
    }

    /// The images `picks` names, as data URLs, from the most recent message
    /// the user sent images with.
    async fn picked(&self, picks: &[usize]) -> Result<Vec<String>, String> {
        let runtime = self.0.runtime().await.map_err(|err| err.to_string())?;
        picked_images(&runtime, picks).await
    }
}

/// Writes picked data URLs into the owner's media directory, so cards and the
/// script hold handles instead of full images; a handle is kept as it is.
pub(super) async fn store_media(
    ride: &crate::ride::Ride,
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
        .filter(|row| row.sender.is_some())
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

/// The image a stored attachment URL names.
pub(super) fn image_source(url: &str) -> Result<ImageSource, String> {
    if let Some(data) = url.strip_prefix("data:") {
        let (media_type, data) = data
            .split_once(";base64,")
            .ok_or("invalid image attachment")?;
        Ok(ImageSource::Base64 {
            media_type: media_type.into(),
            data: data.into(),
        })
    } else {
        Ok(ImageSource::Url {
            url: url.to_string(),
        })
    }
}

/// The image a stored reference names: a media handle is read from the
/// owner's directory, a data URL or a plain URL as it is.
pub(super) async fn image_source_for(context: &Context, url: &str) -> Result<ImageSource, String> {
    if !url.starts_with("asset:") {
        return image_source(url);
    }
    let ride = context.ride().map_err(|err| err.to_string())?;
    let owner = context.owner().await.map_err(|err| err.to_string())?;
    let (bytes, media_type) = ride
        .media_read_handle(&owner, url)
        .await
        .map_err(|err| err.to_string())?;
    Ok(ImageSource::Base64 {
        media_type: media_type.to_string(),
        data: STANDARD.encode(bytes),
    })
}

/// The media type and bytes of a base64 data URL.
fn data_url(url: &str) -> Option<(&str, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    Some((media_type, STANDARD.decode(data).ok()?))
}
