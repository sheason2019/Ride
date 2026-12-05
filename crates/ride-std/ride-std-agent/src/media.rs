//! An agent's media files, kept in the folder of whoever owns them: the
//! `media/` under the owner's `agents/<id>/` directory. A message names a file
//! by its path under that owner; nothing stores the bytes a second time.
//!
//! A sub-agent shares its owner's directory (`AgentRecord::media_owner`), so a
//! picture a conversation names stays one file however deep the family runs.
//!
//! The sniffing half — naming a file by its bytes, dropping inline images — has
//! no opinion about an owner and is what both ends of the bus read a file with.

use crate::ride::std_provider::types::{Base64Image, ContentBlock, ImageSource, ToolResultBlock};
use crate::store::{AGENT, MEDIA, Store, StoreError};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

/// File extension for a sniffed image/video MIME type.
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

/// The file a content-addressed image is kept at, named by its own bytes.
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
        return Some(if bytes.windows(4).any(|window| window == b"webm") {
            "video/webm"
        } else {
            "video/x-matroska"
        });
    }
    None
}

pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    image_type(bytes).or_else(|| video_type(bytes))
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

/// The blocks with every inline image dropped: what an owner-less write keeps.
pub fn drop_inline_images(blocks: &[ContentBlock]) -> Vec<ContentBlock> {
    fn drop_result(block: &ToolResultBlock) -> Option<ToolResultBlock> {
        match block {
            ToolResultBlock::Image(ImageSource::Base64(_)) => None,
            other => Some(other.clone()),
        }
    }

    fn drop(block: &ContentBlock) -> Option<ContentBlock> {
        match block {
            ContentBlock::Image(ImageSource::Base64(_)) => None,
            ContentBlock::ToolResult(result) => {
                let mut kept = result.clone();
                kept.content.retain(|block| drop_result(block).is_some());
                Some(ContentBlock::ToolResult(kept))
            }
            other => Some(other.clone()),
        }
    }

    blocks.iter().filter_map(drop).collect()
}

/// Reads a media file's bytes and type, refusing anything over its cap: a
/// video streams in ranges, so its file is not held whole.
pub async fn read_file(path: &Path) -> Result<(Vec<u8>, &'static str), StoreError> {
    let meta = std::fs::metadata(path)?;
    let head = read_head(path)?;
    let media_type = media_type(&head).ok_or_else(|| StoreError::Usage {
        usage: "media must be an image or a video".into(),
    })?;
    let limit = if media_type.starts_with("video/") {
        MAX_VIDEO_BYTES
    } else {
        MAX_MEDIA_BYTES
    };
    if meta.len() > limit as u64 {
        return Err(StoreError::Usage {
            usage: format!("a media file is at most {limit} bytes"),
        });
    }
    Ok((std::fs::read(path)?, media_type))
}

fn read_head(path: &Path) -> Result<Vec<u8>, StoreError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head)?;
    head.truncate(read);
    Ok(head)
}

/// One owner's media directory, with the agents' rows it is looked up through.
#[derive(Clone)]
pub struct Media {
    store: Store,
}

impl Media {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    /// The directory `owner` keeps its own media in. A plain id is required:
    /// the path is joined to a directory the caller named, so a separator in it
    /// would step out of the agents' tree.
    pub async fn dir(&self, owner: &str) -> Result<PathBuf, StoreError> {
        let home = self
            .store
            .agent_home(owner)
            .ok_or_else(|| StoreError::UnknownAgent {
                id: owner.to_string(),
            })?;
        Ok(home.join(MEDIA))
    }

    /// The owner an agent's files belong to, read off its row.
    pub async fn owner_of(&self, agent_id: &str) -> Result<String, StoreError> {
        let home = self
            .store
            .agent_home(agent_id)
            .ok_or_else(|| StoreError::UnknownAgent {
                id: agent_id.to_string(),
            })?;
        let row = self
            .store
            .read::<crate::record::AgentRecord>(&home.join(AGENT))
            .await?
            .ok_or_else(|| StoreError::UnknownAgent {
                id: agent_id.to_string(),
            })?;
        Ok(row.media_owner().to_string())
    }

    /// The file `relative` names under `owner`'s media directory. A relative
    /// path that climbs out, or names another drive, is refused.
    pub async fn path(&self, owner: &str, relative: &str) -> Result<PathBuf, StoreError> {
        let relative = Path::new(relative);
        if relative.is_absolute()
            || relative
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(StoreError::Usage {
                usage: "a media path must stay under its owner's directory".into(),
            });
        }
        Ok(self.dir(owner).await?.join(relative))
    }

    /// The file a handle names: an `asset:<relative path>`, or a plain path
    /// resolved under the owner's directory when it is relative.
    pub async fn handle(&self, owner: &str, handle: &str) -> Result<PathBuf, StoreError> {
        let handle = handle.trim();
        if let Some(relative) = handle.strip_prefix("asset:") {
            return self.path(owner, relative).await;
        }
        if Path::new(handle).is_absolute() {
            return Ok(PathBuf::from(handle));
        }
        self.path(owner, handle).await
    }

    /// Reads a file named by a handle, with the same cap as [`Self::read`].
    pub async fn read_handle(
        &self,
        owner: &str,
        handle: &str,
    ) -> Result<(Vec<u8>, &'static str), StoreError> {
        read_file(&self.handle(owner, handle).await?).await
    }

    /// Writes `bytes` as media under `owner`, making its directories.
    pub async fn write(&self, owner: &str, relative: &str, bytes: &[u8]) -> Result<(), StoreError> {
        if bytes.is_empty() {
            return Err(StoreError::Usage {
                usage: "a media file needs bytes".into(),
            });
        }
        let limit = if media_type(bytes).is_some_and(|media_type| media_type.starts_with("video/"))
        {
            MAX_VIDEO_BYTES
        } else {
            MAX_MEDIA_BYTES
        };
        if bytes.len() > limit {
            return Err(StoreError::Usage {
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

    /// The blocks `content` holds with every inline image turned into a
    /// reference: the bytes go to a content-addressed file under the agent's
    /// owner, so the same image is written once and a record names it by path.
    /// An image whose bytes cannot be written is dropped: a picture that will
    /// not load is a picture that is missing, and the conversation around it
    /// still reads.
    /// Externalizes inline base64 images, taking pre-decoded bytes in encounter
    /// order so user prompts are decoded only once during validation.
    pub async fn externalize_decoded(
        &self,
        agent_id: &str,
        content: Vec<ContentBlock>,
        mut decoded: std::collections::VecDeque<Vec<u8>>,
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
                            continue;
                        }
                        inner.push(block);
                    }
                    result.content = inner;
                    kept.push(ContentBlock::ToolResult(result));
                }
                other => kept.push(other),
            }
        }
        kept
    }

    /// Writes `ToolResult` or general content blocks' inline base64 images to media files.
    pub async fn externalize(
        &self,
        agent_id: &str,
        content: Vec<ContentBlock>,
    ) -> Vec<ContentBlock> {
        self.externalize_decoded(agent_id, content, Default::default())
            .await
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

    /// The file an image `url` names is kept in, as a path on this machine:
    /// what a model that cannot see images is told instead, for it to point a
    /// tool that looks at images for it. `None` for a handle that is not this
    /// owner's, or names nothing kept.
    pub async fn place(&self, agent_id: &str, url: &str) -> Option<String> {
        let relative = url.strip_prefix("asset:")?;
        let owner = self.owner_of(agent_id).await.ok()?;
        let path = self.dir(&owner).await.ok()?.join(relative);
        path.try_exists()
            .unwrap_or(false)
            .then(|| path.display().to_string())
    }

    /// The image an outgoing request's `url` names, read for the model: an
    /// `asset:` handle becomes the bytes it names under `agent_id`'s owner.
    /// A plain URL, or a handle that cannot be read, is `None` and goes as it
    /// is.
    pub async fn resolve(&self, agent_id: &str, url: &str) -> Option<ImageSource> {
        if !url.starts_with("asset:") {
            return None;
        }
        let owner = self.owner_of(agent_id).await.ok()?;
        let (bytes, media_type) = self.read_handle(&owner, url).await.ok()?;
        // Only an image is something a model reads: a video goes to a screen.
        if !media_type.starts_with("image/") {
            return None;
        }
        Some(ImageSource::Base64(Base64Image {
            media_type: media_type.to_string(),
            data: STANDARD.encode(bytes),
        }))
    }
}
