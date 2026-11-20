//! The names media files go by: the hash a message references, and the
//! kinds a screen reads. The reading and writing of the files themselves is
//! the workspace's; these are the shapes both ends agree on.
use crate::error::RideError;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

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

pub async fn read_file(path: &Path) -> Result<(Vec<u8>, &'static str), RideError> {
    let meta = std::fs::metadata(path)?;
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
    let bytes = std::fs::read(path)?;
    Ok((bytes, media_type))
}

pub async fn read_head(path: &Path) -> Result<Vec<u8>, RideError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head)?;
    head.truncate(read);
    Ok(head)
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
