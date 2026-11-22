//! A workspace's media files, kept in the folder of whoever owns them: the
//! `media/` under an agent's directory. A message names a file by its path
//! under that owner; nothing stores the bytes a second time.

use super::Ride;
use crate::workspace::error::RideError;
use crate::workspace::store::{AGENT, Store, model::agents};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
pub use ride_std_core::media::{MAX_MEDIA_BYTES, MAX_VIDEO_BYTES};
use ride_std_core::types::{ContentBlock, ImageSource};
use std::path::{Path, PathBuf};

/// Reads a media file's bytes and type, refusing anything over its cap: a
/// video streams in ranges, so its file is not held whole.
pub async fn read_file(path: &Path) -> Result<(Vec<u8>, &'static str), RideError> {
    let meta = std::fs::metadata(path)?;
    let head = read_head(path).await?;
    let media_type = ride_std_core::media::media_type(&head).ok_or_else(|| RideError::Usage {
        usage: "media must be an image or a video".into(),
    })?;
    let limit = if media_type.starts_with("video/") {
        MAX_VIDEO_BYTES
    } else {
        MAX_MEDIA_BYTES
    };
    if meta.len() > limit as u64 {
        return Err(RideError::Usage {
            usage: format!("a media file is at most {limit} bytes"),
        });
    }
    let bytes = std::fs::read(path)?;
    Ok((bytes, media_type))
}

async fn read_head(path: &Path) -> Result<Vec<u8>, RideError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head)?;
    head.truncate(read);
    Ok(head)
}

/// The name of the directory an owner keeps its media in.
const MEDIA: &str = "media";

impl Ride {
    /// The directory `owner` keeps its own media in.
    pub async fn media_dir(&self, owner: &str) -> Result<PathBuf, RideError> {
        safe_owner(owner)?;
        let home = self
            .store
            .agent_home(owner)
            .await?
            .ok_or_else(|| RideError::UnknownAgent { id: owner.into() })?;
        Ok(home.join(MEDIA))
    }

    /// The id whose media a conversation owns: the top-level agent's id for
    /// an agent and its sub-agents.
    pub async fn media_owner(&self, id: &str) -> Result<String, RideError> {
        media_owner(&self.store, id).await
    }

    /// The file `relative` names under `owner`'s own directory. A relative
    /// path that climbs out, or names another drive, is refused.
    pub async fn media_path(&self, owner: &str, relative: &str) -> Result<PathBuf, RideError> {
        let relative = Path::new(relative);
        if relative.is_absolute()
            || relative
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(RideError::Usage {
                usage: "a media path must stay under its owner's directory".into(),
            });
        }
        Ok(self.media_dir(owner).await?.join(relative))
    }

    /// The file `relative` names under `owner`'s media directory.
    pub async fn media_find(&self, owner: &str, relative: &str) -> Result<PathBuf, RideError> {
        self.media_path(owner, relative).await
    }

    /// The file a handle names: an `asset:<relative path>`, or a plain path
    /// resolved under the owner's directories when it is relative.
    pub async fn media_handle(&self, owner: &str, handle: &str) -> Result<PathBuf, RideError> {
        let handle = handle.trim();
        if let Some(relative) = handle.strip_prefix("asset:") {
            return self.media_find(owner, relative).await;
        }
        if Path::new(handle).is_absolute() {
            return Ok(PathBuf::from(handle));
        }
        self.media_find(owner, handle).await
    }

    /// Reads a media file, refusing one larger than the app handles.
    pub async fn media_read(
        &self,
        owner: &str,
        relative: &str,
    ) -> Result<(Vec<u8>, &'static str), RideError> {
        let path = self.media_find(owner, relative).await?;
        read_file(&path).await
    }

    /// Reads a file named by a handle, with the same cap as [`Self::media_read`].
    pub async fn media_read_handle(
        &self,
        owner: &str,
        handle: &str,
    ) -> Result<(Vec<u8>, &'static str), RideError> {
        let path = self.media_handle(owner, handle).await?;
        read_file(&path).await
    }

    /// Writes `bytes` as media under `owner`, making its directories.
    pub async fn media_write(
        &self,
        owner: &str,
        relative: &str,
        bytes: &[u8],
    ) -> Result<(), RideError> {
        if bytes.is_empty() {
            return Err(RideError::Usage {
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
            return Err(RideError::Usage {
                usage: format!("a media file is at most {limit} bytes"),
            });
        }
        let path = self.media_path(owner, relative).await?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }

    /// The blocks `content` holds with every inline image turned into a
    /// reference: the bytes go to a content-addressed file under `agent_id`'s
    /// owner, so the same image is written once and a record names it by path.
    ///
    /// No inline image survives this, written or not. The document is what
    /// every side syncs and keeps: bytes left in it are bytes every client
    /// copies, every open re-reads, and every frame that touches the record
    /// carries — one pasted screenshot grows the conversation for good, and
    /// there is no way to take it back out. An image whose bytes cannot be
    /// written is dropped instead: a picture that will not load is a picture
    /// that is missing, and the conversation around it still reads.
    pub async fn externalize_images(
        &self,
        agent_id: &str,
        content: Vec<ContentBlock>,
    ) -> Vec<ContentBlock> {
        // An owner is where the bytes would be kept. Without one they cannot
        // be kept at all, and an inline image left here is one the document
        // carries for good — so the pictures go, and the words stay.
        let Ok(owner) = self.media_owner(agent_id).await else {
            return content.into_iter().filter_map(drop_inline_images).collect();
        };
        let mut content = content;
        externalize_blocks(self, &owner, &mut content).await;
        content
    }

    /// The file an image `url` names is kept in, as a path on this machine:
    /// what a model that cannot see images is told instead, for it to point
    /// a tool that looks at images for it. `None` for a handle that is not
    /// this owner's, or names nothing kept.
    pub async fn place_image(&self, agent_id: &str, url: &str) -> Option<String> {
        let relative = url.strip_prefix("asset:")?;
        let owner = self.media_owner(agent_id).await.ok()?;
        let path = self.media_dir(&owner).await.ok()?.join(relative);
        path.try_exists()
            .unwrap_or(false)
            .then(|| path.display().to_string())
    }

    /// The image an outgoing request's `url` names, read for the model: an
    /// `asset:` handle becomes the bytes it names under `agent_id`'s owner.
    /// A plain URL, or a handle that cannot be read, is `None` and goes as it
    /// is.
    pub async fn resolve_image(&self, agent_id: &str, url: &str) -> Option<ImageSource> {
        if !url.starts_with("asset:") {
            return None;
        }
        let owner = self.media_owner(agent_id).await.ok()?;
        let (bytes, media_type) = self.media_read_handle(&owner, url).await.ok()?;
        // Only an image is something a model reads: a video goes to a screen.
        if !media_type.starts_with("image/") {
            return None;
        }
        Some(ImageSource::Base64 {
            media_type: media_type.to_string(),
            data: STANDARD.encode(bytes),
        })
    }
}

/// Turns every inline image in `blocks` into a reference, in place: an image
/// at the top level, or one a tool result carries.
///
/// An image that cannot be kept is taken out of the blocks rather than left
/// inline. Nothing here may fail the caller: a conversation is worth more than
/// the picture in it.
async fn externalize_blocks(ride: &Ride, owner: &str, blocks: &mut Vec<ContentBlock>) {
    let mut kept = Vec::with_capacity(blocks.len());
    for block in std::mem::take(blocks) {
        match block {
            // The bytes may not be written. Then the picture is lost and the
            // conversation keeps its words.
            ContentBlock::Image { source } => {
                if let Some(reference) = externalize_image(ride, owner, source).await {
                    kept.push(ContentBlock::Image { source: reference });
                }
            }
            ContentBlock::ToolResult(mut result) => {
                // A result's own blocks are images and text: one level is all
                // the nesting there is, so it is walked here rather than
                // handed back to this function, which would need boxing.
                let mut inner = Vec::with_capacity(result.content.len());
                for block in std::mem::take(&mut result.content) {
                    if let ContentBlock::Image { source } = block {
                        if let Some(reference) = externalize_image(ride, owner, source).await {
                            inner.push(ContentBlock::Image { source: reference });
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
    *blocks = kept;
}

/// The reference an inline image becomes, once its bytes are written.
///
/// `None` for one already a reference — nothing to do — and for one whose
/// bytes cannot be read or written: an inline image is never handed back, so
/// the document cannot keep the bytes.
async fn externalize_image(ride: &Ride, owner: &str, source: ImageSource) -> Option<ImageSource> {
    let ImageSource::Base64 { data, .. } = source else {
        return Some(source);
    };
    let bytes = STANDARD.decode(data.as_bytes()).ok()?;
    let relative = content_path(&bytes);
    ride.media_write(owner, &relative, &bytes).await.ok()?;
    Some(ImageSource::Url {
        url: format!("asset:{relative}"),
    })
}

/// `block` with any inline image taken out of it: the block itself when it
/// carries none, and none at all when it was one.
fn drop_inline_images(block: ContentBlock) -> Option<ContentBlock> {
    match block {
        ContentBlock::Image { .. } => None,
        ContentBlock::ToolResult(mut result) => {
            result.content = result
                .content
                .into_iter()
                .filter_map(drop_inline_images)
                .collect();
            Some(ContentBlock::ToolResult(result))
        }
        other => Some(other),
    }
}

pub use ride_std_core::media::content_path;

// The kinds a media file can be are the conversation crate's: a client names
// an image by the same sniffing a write here does, and two sniffs are two
// answers waiting to disagree.
pub use ride_std_core::media::media_type;

fn safe_owner(owner: &str) -> Result<&str, RideError> {
    let owner = owner.trim();
    if owner.is_empty() || owner.starts_with('.') || owner.contains(['/', '\\', ':', '\0']) {
        return Err(RideError::Usage {
            usage: "a media owner must be a plain id".into(),
        });
    }
    Ok(owner)
}

/// The media owner an agent's files belong to: its top-level agent.
/// belongs to the top of its parent chain.
pub(crate) async fn media_owner(store: &Store, id: &str) -> Result<String, RideError> {
    let Some(home) = store.agent_home(id).await? else {
        return Err(RideError::UnknownAgent { id: id.to_string() });
    };
    let Some(mut agent) = store.read::<agents::Model>(&home.join(AGENT)).await? else {
        return Err(RideError::UnknownAgent { id: id.to_string() });
    };
    let mut owner = agent.id.clone();
    while let Some(parent) = agent.parent_id.clone() {
        let Some(next_home) = store.agent_home(&parent).await? else {
            break;
        };
        let Some(next) = store.read::<agents::Model>(&next_home.join(AGENT)).await? else {
            break;
        };
        owner = next.id.clone();
        agent = next;
    }
    Ok(owner)
}
