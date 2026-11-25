//! The names media files go by: the hash a message references, and the
//! kinds a screen reads. The reading and writing of the files themselves is
//! the workspace's; these are the shapes both ends agree on.
use crate::error::RideError;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;

/// The largest video a screen streams: a player reads it a range at a time,
/// so the file itself is never held whole.
pub const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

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

/// A media file's type by its first bytes: an image, a video, or nothing.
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

/// `blocks` with inline Base64 images removed, everywhere they can hide —
/// including nested inside tool results. A URL image is already a reference,
/// so it stays; only bytes that would be copied into every client and every
/// frame are dropped. This is the one copy of the rule every module uses.
pub fn drop_inline_images(
    blocks: &[crate::wit::ride::std_protocol::types::ContentBlock],
) -> Vec<crate::wit::ride::std_protocol::types::ContentBlock> {
    use crate::wit::ride::std_protocol::types::{ContentBlock, ImageSource, ToolResultBlock};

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

/// Whether `relative` is a media path that stays under its owner.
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
