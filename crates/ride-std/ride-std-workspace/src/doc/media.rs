//! Media file naming, magic-byte sniffing, inline image stripping and safe
//! relative path checks for the workspace store.

use crate::doc::error::RideError;
use crate::ride::std_provider::types::{ContentBlock, ImageSource, ToolResultBlock};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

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
