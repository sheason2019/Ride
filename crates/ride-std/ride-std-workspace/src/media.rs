//! Agent-owned `media/` storage, image validation/externalization, and
//! model-facing image resolution over `ride-std::agent::{resolve-media, externalize-media}`.

use crate::error::RideError;
use crate::ride::std_provider::types::{
    Base64Image, ContentBlock, ImageSource, Prompt, ToolResultBlock,
};
use crate::store::{AGENT, AgentRecord, MEDIA, Store, unknown_agent};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

pub(crate) fn media_extension(media_type: &str) -> Option<&'static str> {
    match media_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "video/mp4" => Some("mp4"),
        "video/quicktime" => Some("mov"),
        "video/webm" => Some("webm"),
        "video/x-matroska" => Some("mkv"),
        _ => None,
    }
}

pub(crate) fn check_relative(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("a media path must name a file");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err("a media path must be relative");
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err("a media path must stay inside its owner");
        }
    }
    Ok(())
}

pub fn content_path(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let extension = media_type(bytes).and_then(media_extension).unwrap_or("bin");
    format!("images/{hex}.{extension}")
}

fn video_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some(if &bytes[8..12] == b"qt  " {
            "video/quicktime"
        } else {
            "video/mp4"
        });
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some(if bytes.windows(4).any(|w| w == b"webm") {
            "video/webm"
        } else {
            "video/x-matroska"
        });
    }
    None
}

pub fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    image_type(bytes).or_else(|| video_type(bytes))
}

pub(crate) fn check_images(content: &[ContentBlock]) -> Result<VecDeque<Vec<u8>>, String> {
    let mut decoded = VecDeque::new();
    for (i, block) in content.iter().enumerate() {
        let ContentBlock::Image(ImageSource::Base64(image)) = block else {
            continue;
        };
        let mt = image.media_type.trim();
        if mt.is_empty() || !mt.contains('/') {
            return Err(format!(
                "block #{i}: media_type must be a non-empty MIME type, got {mt:?}"
            ));
        }
        if image.data.is_empty() {
            return Err(format!("block #{i}: empty base64 data"));
        }
        let bytes = STANDARD
            .decode(image.data.as_bytes())
            .map_err(|e| format!("block #{i}: invalid base64 ({e})"))?;
        decoded.push_back(bytes);
    }
    Ok(decoded)
}

pub fn drop_inline_images(blocks: &[ContentBlock]) -> Vec<ContentBlock> {
    fn keep_block(block: &ContentBlock) -> Option<ContentBlock> {
        match block {
            ContentBlock::Image(ImageSource::Base64(_)) => None,
            ContentBlock::ToolResult(result) => {
                let mut kept = result.clone();
                kept.content
                    .retain(|b| !matches!(b, ToolResultBlock::Image(ImageSource::Base64(_))));
                Some(ContentBlock::ToolResult(kept))
            }
            other => Some(other.clone()),
        }
    }
    blocks.iter().filter_map(keep_block).collect()
}

#[derive(Clone)]
pub struct Media {
    store: Store,
}

impl Media {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    pub async fn dir(&self, owner: &str) -> Result<PathBuf, RideError> {
        let home = self
            .store
            .agent_home(owner)
            .ok_or_else(|| unknown_agent(owner))?;
        Ok(home.join(MEDIA))
    }

    pub async fn owner_of(&self, agent_id: &str) -> Result<String, RideError> {
        let home = self
            .store
            .agent_home(agent_id)
            .ok_or_else(|| unknown_agent(agent_id))?;
        let row = self
            .store
            .read::<AgentRecord>(&home.join(AGENT))
            .await?
            .ok_or_else(|| unknown_agent(agent_id))?;
        Ok(row.media_owner().to_string())
    }

    pub async fn path(&self, owner: &str, relative: &str) -> Result<PathBuf, RideError> {
        let rel = Path::new(relative);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(RideError::Usage {
                usage: "a media path must stay under its owner's directory".into(),
            });
        }
        Ok(self.dir(owner).await?.join(rel))
    }

    pub async fn read_handle(
        &self,
        owner: &str,
        handle: &str,
    ) -> Result<(Vec<u8>, &'static str), RideError> {
        let handle = handle.trim();
        let path = if let Some(rel) = handle.strip_prefix("asset:") {
            self.path(owner, rel).await?
        } else if Path::new(handle).is_absolute() {
            PathBuf::from(handle)
        } else {
            self.path(owner, handle).await?
        };
        let meta = std::fs::metadata(&path)?;
        let mut file = std::fs::File::open(&path)?;
        let mut head = vec![0u8; 256];
        let read = std::io::Read::read(&mut file, &mut head)?;
        head.truncate(read);
        let mt = media_type(&head).ok_or_else(|| RideError::Usage {
            usage: "media must be an image or a video".into(),
        })?;
        let limit = if mt.starts_with("video/") {
            MAX_VIDEO_BYTES
        } else {
            MAX_MEDIA_BYTES
        };
        if meta.len() > limit as u64 {
            return Err(RideError::Usage {
                usage: format!("a media file is at most {limit} bytes"),
            });
        }
        Ok((std::fs::read(&path)?, mt))
    }

    pub async fn write(&self, owner: &str, relative: &str, bytes: &[u8]) -> Result<(), RideError> {
        if bytes.is_empty() {
            return Err(RideError::Usage {
                usage: "a media file needs bytes".into(),
            });
        }
        let limit = if media_type(bytes).is_some_and(|m| m.starts_with("video/")) {
            MAX_VIDEO_BYTES
        } else {
            MAX_MEDIA_BYTES
        };
        if bytes.len() > limit {
            return Err(RideError::Usage {
                usage: format!("a media file is at most {limit} bytes"),
            });
        }
        let path = self.path(owner, relative).await?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }

    pub async fn externalize_decoded(
        &self,
        agent_id: &str,
        content: Vec<ContentBlock>,
        mut decoded: VecDeque<Vec<u8>>,
    ) -> Vec<ContentBlock> {
        let Ok(owner) = self.owner_of(agent_id).await else {
            return drop_inline_images(&content);
        };
        let mut kept = Vec::with_capacity(content.len());
        for block in content {
            match block {
                ContentBlock::Image(source) => {
                    if let Some(reference) =
                        self.write_source(&owner, source, decoded.pop_front()).await
                    {
                        kept.push(ContentBlock::Image(reference));
                    }
                }
                ContentBlock::ToolResult(mut result) => {
                    let mut inner = Vec::with_capacity(result.content.len());
                    for block in std::mem::take(&mut result.content) {
                        if let ToolResultBlock::Image(source) = block {
                            if let Some(reference) =
                                self.write_source(&owner, source, decoded.pop_front()).await
                            {
                                inner.push(ToolResultBlock::Image(reference));
                            }
                        } else {
                            inner.push(block);
                        }
                    }
                    result.content = inner;
                    kept.push(ContentBlock::ToolResult(result));
                }
                other => kept.push(other),
            }
        }
        kept
    }

    async fn write_source(
        &self,
        owner: &str,
        source: ImageSource,
        predecoded: Option<Vec<u8>>,
    ) -> Option<ImageSource> {
        let ImageSource::Base64(image) = source else {
            return Some(source);
        };
        let bytes = match predecoded {
            Some(bytes) => bytes,
            None => STANDARD.decode(image.data.as_bytes()).ok()?,
        };
        let relative = content_path(&bytes);
        self.write(owner, &relative, &bytes).await.ok()?;
        Some(ImageSource::Url(format!("asset:{relative}")))
    }

    async fn place(&self, agent_id: &str, url: &str) -> Option<String> {
        let relative = url.strip_prefix("asset:")?;
        let owner = self.owner_of(agent_id).await.ok()?;
        let path = self.dir(&owner).await.ok()?.join(relative);
        path.try_exists()
            .unwrap_or(false)
            .then(|| path.display().to_string())
    }

    async fn resolve(&self, agent_id: &str, url: &str) -> Option<ImageSource> {
        if !url.starts_with("asset:") {
            return None;
        }
        let owner = self.owner_of(agent_id).await.ok()?;
        let (bytes, mt) = self.read_handle(&owner, url).await.ok()?;
        if !mt.starts_with("image/") {
            return None;
        }
        Some(ImageSource::Base64(Base64Image {
            media_type: mt.to_string(),
            data: STANDARD.encode(bytes),
        }))
    }

    async fn adapt_image(&self, source: ImageSource, agent_id: &str, vision: bool) -> ContentBlock {
        match source {
            ImageSource::Url(url) if !vision => {
                let text = match self.place(agent_id, &url).await {
                    Some(path) => format!(
                        "（一张图片，保存在服务器：{path}）\n\
                         此模型不接收图片输入。如需了解图片内容，请用图片分析工具\
                         （如 `mcpx exec zai-mcp-server analyze_image`），把上面的路径作为 image_source 参数。"
                    ),
                    None => format!(
                        "（一张图片，句柄 {url}）\n此模型不接收图片输入，且该句柄未能定位到文件。"
                    ),
                };
                ContentBlock::Text(text)
            }
            ImageSource::Url(url) => match self.resolve(agent_id, &url).await {
                Some(resolved) => ContentBlock::Image(resolved),
                None => ContentBlock::Image(ImageSource::Url(url)),
            },
            ImageSource::Base64(image) if !vision => ContentBlock::Text(format!(
                "（一张内嵌的 {} 图片）\n\
                 此模型不接收图片输入，且该图片未外置为文件，无法引用。",
                image.media_type
            )),
            other => ContentBlock::Image(other),
        }
    }

    pub async fn resolve_prompts(
        &self,
        agent_id: &str,
        mut prompts: Vec<Prompt>,
        vision: bool,
    ) -> Vec<Prompt> {
        for prompt in &mut prompts {
            for block in &mut prompt.content {
                match block {
                    ContentBlock::Image(source) => {
                        *block = self.adapt_image(source.clone(), agent_id, vision).await;
                    }
                    ContentBlock::ToolResult(result) => {
                        for b in &mut result.content {
                            let ToolResultBlock::Image(source) = b else {
                                continue;
                            };
                            *b = match self.adapt_image(source.clone(), agent_id, vision).await {
                                ContentBlock::Image(replacement) => {
                                    ToolResultBlock::Image(replacement)
                                }
                                ContentBlock::Text(note) => ToolResultBlock::Text(note),
                                _ => continue,
                            };
                        }
                    }
                    _ => {}
                }
            }
        }
        prompts
    }
}
