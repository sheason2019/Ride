//! A workspace's media files, kept in the folder of whoever owns them: the
//! `media/` under an agent's directory, a Narrator save's, or a Story's. A
//! message or a card names a file by its path under that owner; nothing
//! stores the bytes a second time. A Narrator also reads the Story's media,
//! where the script's reference images are.

use super::Ride;
use crate::error::RideError;
use crate::store::{
    AGENT, STORY, Store,
    model::{agents, stories},
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ride_kernel::{ContentBlock, ImageSource};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The largest file this app reads or writes as media.
pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;

/// The largest video a screen streams: a player reads it a range at a time,
/// so the file itself is never held whole.
pub const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

/// The name of the directory an owner keeps its media in.
const MEDIA: &str = "media";

impl Ride {
    /// The directory `owner` keeps its own media in: inside the folder of an
    /// agent, a Narrator save, or a Story.
    pub async fn media_dir(&self, owner: &str) -> Result<PathBuf, RideError> {
        safe_owner(owner)?;
        if let Some(home) = self.store.agent_home(owner).await? {
            return Ok(home.join(MEDIA));
        }
        if self
            .store
            .read::<stories::Model>(&self.store.story(owner).join(STORY))
            .await?
            .is_some()
        {
            return Ok(self.store.story(owner).join(MEDIA));
        }
        Err(RideError::UnknownAgent { id: owner.into() })
    }

    /// The id whose media a conversation owns: a Story's id for the archive
    /// itself, a Narrator save's id for the save and its workers, and the
    /// top-level agent's id for an agent and its sub-agents.
    pub async fn media_owner(&self, id: &str) -> Result<String, RideError> {
        media_owner(&self.store, id).await
    }

    /// The directories `owner`'s media may be read from, its own first: a
    /// Narrator also reads the media of the Story it plays.
    async fn media_roots(&self, owner: &str) -> Result<Vec<PathBuf>, RideError> {
        safe_owner(owner)?;
        let mut roots = Vec::new();
        if let Some(home) = self.store.agent_home(owner).await? {
            roots.push(home.join(MEDIA));
            if let Some(row) = self.store.read::<agents::Model>(&home.join(AGENT)).await? {
                if let Some(story) = row.story_id {
                    roots.push(self.store.story(&story).join(MEDIA));
                }
            }
        } else if self
            .store
            .read::<stories::Model>(&self.store.story(owner).join(STORY))
            .await?
            .is_some()
        {
            roots.push(self.store.story(owner).join(MEDIA));
        }
        Ok(roots)
    }

    /// The file `relative` names under `owner`'s own directory. A relative
    /// path that climbs out, or names another drive, is refused.
    pub async fn media_path(&self, owner: &str, relative: &str) -> Result<PathBuf, RideError> {
        Ok(self.media_dir(owner).await?.join(safe_relative(relative)?))
    }

    /// The file `relative` names, looked for in each of `owner`'s media
    /// directories: its own first, then the Story's for a Narrator.
    pub async fn media_find(&self, owner: &str, relative: &str) -> Result<PathBuf, RideError> {
        let relative = safe_relative(relative)?;
        for root in self.media_roots(owner).await? {
            let path = root.join(&relative);
            if tokio::fs::metadata(&path).await.is_ok() {
                return Ok(path);
            }
        }
        // Nothing holds it: the name the first directory would give it.
        Ok(self.media_dir(owner).await?.join(relative))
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
            tokio::fs::create_dir_all(parent).await?;
        }
        let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        tokio::fs::write(&temp, bytes).await?;
        tokio::fs::rename(&temp, &path).await?;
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
        let roots = self.media_roots(&owner).await.ok()?;
        for root in roots {
            let path = root.join(relative);
            if tokio::fs::try_exists(&path).await.unwrap_or(false) {
                return Some(path.display().to_string());
            }
        }
        None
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
            ContentBlock::Image { source } => {
                match externalize_image(ride, owner, source).await {
                    Some(reference) => kept.push(ContentBlock::Image { source: reference }),
                    // The bytes would not be written. The picture is lost and
                    // the conversation keeps its words.
                    None => {}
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

/// The path an image's bytes are kept at under its owner: its content hash, so
/// the same bytes are one file, written once.
///
/// A client that keeps the bytes itself, before the document ever names them,
/// names them the same way here — the hash is of the bytes, not of who wrote
/// them, so the two sides land on one path and one file.
pub fn content_path(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let extension = media_type(bytes).map_or("bin", |media_type| match media_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        _ => "bin",
    });
    format!("images/{hex}.{extension}")
}

/// Reads a file as media, with the size cap and a media type.
pub async fn read_file(path: &Path) -> Result<(Vec<u8>, &'static str), RideError> {
    let meta = tokio::fs::metadata(path).await?;
    let head = read_head(path).await?;
    let media_type = media_type(&head).ok_or_else(|| RideError::Usage {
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
    let bytes = tokio::fs::read(path).await?;
    Ok((bytes, media_type))
}

/// The first bytes of a file: enough for its type.
pub async fn read_head(path: &Path) -> Result<Vec<u8>, RideError> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head).await?;
    head.truncate(read);
    Ok(head)
}

/// A media file's type by its first bytes: an image, a video, or nothing.
pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    image_type(bytes).or_else(|| video_type(bytes))
}

/// An image's type by its first bytes, when it is one: what a prompt
/// may attach.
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

/// A video's type by its container: an ISO base media file (MP4, QuickTime),
/// or an EBML one (WebM, Matroska).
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

fn safe_owner(owner: &str) -> Result<&str, RideError> {
    let owner = owner.trim();
    if owner.is_empty() || owner.starts_with('.') || owner.contains(['/', '\\', ':', '\0']) {
        return Err(RideError::Usage {
            usage: "a media owner must be a plain id".into(),
        });
    }
    Ok(owner)
}

/// Whether `relative` is a media path that stays under its owner: the rule
/// [`Ride::media_path`] applies.
pub fn is_safe_relative(relative: &str) -> bool {
    safe_relative(relative).is_ok()
}

fn safe_relative(relative: &str) -> Result<PathBuf, RideError> {
    let relative = relative.trim().replace('\\', "/");
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\0') {
        return Err(RideError::Usage {
            usage: "a media path must be relative".into(),
        });
    }
    let mut path = PathBuf::new();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err(RideError::Usage {
                usage: "a media path must stay inside its owner".into(),
            });
        }
        path.push(part);
    }
    Ok(path)
}

/// The media owner an agent's files belong to. A Story is its own owner; a
/// Narrator or its worker belongs to the Story it plays; any other agent
/// belongs to the top of its parent chain.
pub(crate) async fn media_owner(store: &Store, id: &str) -> Result<String, RideError> {
    if store
        .read::<stories::Model>(&store.story(id).join(STORY))
        .await?
        .is_some()
    {
        return Ok(id.to_string());
    }
    let Some(home) = store.agent_home(id).await? else {
        return Err(RideError::UnknownAgent { id: id.to_string() });
    };
    let Some(mut agent) = store.read::<agents::Model>(&home.join(AGENT)).await? else {
        return Err(RideError::UnknownAgent { id: id.to_string() });
    };
    if let Some(story) = agent.story_id.clone() {
        return Ok(story);
    }
    let mut owner = agent.id.clone();
    while let Some(parent) = agent.parent_id.clone() {
        let Some(next_home) = store.agent_home(&parent).await? else {
            break;
        };
        let Some(next) = store.read::<agents::Model>(&next_home.join(AGENT)).await? else {
            break;
        };
        if let Some(story) = next.story_id.clone() {
            return Ok(story);
        }
        owner = next.id.clone();
        agent = next;
    }
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_media_path_stays_under_its_owner() {
        assert!(safe_relative("scenes/a.png").is_ok());
        for path in ["", "/a.png", "../a.png", "scenes/../../a.png", "C:/a.png"] {
            assert!(safe_relative(path).is_err(), "{path}");
        }
    }

    #[test]
    fn an_owner_is_one_plain_segment() {
        assert!(safe_owner("01a17184-79ae-73a2-9783-91730984cdc5").is_ok());
        for owner in ["", ".", "../a", "a/b", r"a\b", "a:b"] {
            assert!(safe_owner(owner).is_err(), "{owner}");
        }
    }
}
