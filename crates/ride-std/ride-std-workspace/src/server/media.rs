//! Media files, served and uploaded by path over `/api/media/{ctx}/{rel}`.
//!
//! The bytes are `ride-std-agent`'s: it owns `agents/<id>/media/`. This gateway
//! asks for the directory once, then reads (or writes) the file straight off
//! the disk — a video streams a range at a time, and no range read should carry
//! a file across the bus.

use crate::agent_api::{self, Request};
use crate::platform::wire::header_value;
use crate::server::response::{ServeError, ServerResponse};
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path as FsPath;

/// The largest image a message may carry.
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
/// The largest video a range read may name: its file is never held whole.
const MAX_VIDEO_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
}

/// The owner whose media a request names: an agent's id, which is also the
/// directory its files sit under.
pub(crate) async fn handle_post_media(
    context: &str,
    path: &str,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    if body.len() as u64 > MAX_MEDIA_BYTES {
        return Ok(ServerResponse::text(413, "media file is too large"));
    }
    let relative = path.trim_start_matches('/').to_string();
    let bytes_base64 = crate::doc::wire::encode_bytes(body);
    agent_api::call(&Request::MediaWrite {
        owner: context.to_string(),
        relative: relative.clone(),
        bytes_base64,
    })
    .await?;
    Ok(ServerResponse::json(200, &Kept { path: relative }))
}

pub(crate) async fn handle_get_media(
    context: &str,
    path: &str,
    headers: &[(String, String)],
) -> ServerResponse {
    let path = path.trim_start_matches('/');
    // The path is joined onto a directory this process may read: `..` or an
    // absolute path would step out of it and serve any file the daemon can.
    if let Some(reason) = unsafe_relative(path) {
        return ServerResponse::text(400, reason);
    }
    let dir = match media_dir(context).await {
        Ok(dir) => dir,
        Err(err) => return err.into_response(),
    };
    let file = dir.join(path);
    let len = match std::fs::metadata(&file) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ServerResponse::text(404, "media file not found");
        }
        Err(err) => return io_response(err),
    };
    if len > MAX_VIDEO_BYTES {
        return ServerResponse::text(413, "media file is too large");
    }
    let media_type = match read_head(&file) {
        Ok(head) => media_type(&head).unwrap_or("application/octet-stream"),
        Err(err) => return io_response(err),
    };
    let range = match parse_range(header_value(headers, "range"), len) {
        Ok(range) => range,
        Err(()) => {
            return ServerResponse::bytes(416, media_type, Vec::new())
                .with_header("content-range", format!("bytes */{len}"));
        }
    };
    let (start, end) = range.unwrap_or((0, len.saturating_sub(1)));
    let slice_len = if len == 0 {
        0
    } else {
        (end.saturating_sub(start) + 1) as usize
    };
    let mut f = match std::fs::File::open(&file) {
        Ok(f) => f,
        Err(err) => return io_response(err),
    };
    if start > 0
        && let Err(err) = f.seek(SeekFrom::Start(start))
    {
        return io_response(err);
    }
    let mut out = vec![0u8; slice_len];
    let mut read_total = 0usize;
    while read_total < slice_len {
        match f.read(&mut out[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total += n,
            Err(err) => return io_response(err),
        }
    }
    out.truncate(read_total);
    let status = if range.is_some() { 206 } else { 200 };
    let mut resp = ServerResponse::bytes(status, media_type, out)
        .with_header("cache-control", "private, max-age=31536000, immutable")
        .with_header("accept-ranges", "bytes")
        .with_header("content-length", read_total.to_string());
    if range.is_some() {
        resp = resp.with_header("content-range", format!("bytes {start}-{end}/{len}"));
    }
    resp
}

/// Why `path` may not be joined onto a media directory, or none when it may.
/// A bundle import's own check has the same rules; a ranged read has to apply
/// them too, because the URL is a caller's.
pub(crate) fn unsafe_relative(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("a media path must name a file");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Some("a media path must be relative");
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Some("a media path must stay inside its owner");
        }
    }
    None
}

/// The directory `owner` keeps its media in, asked of the agent module once.
pub(crate) async fn media_dir(owner: &str) -> Result<std::path::PathBuf, ServeError> {
    let path = agent_api::path(&Request::MediaDir {
        owner: owner.to_string(),
    })
    .await?;
    Ok(std::path::PathBuf::from(path))
}

/// Every file under `root`, named relative to it, refusing anything past its
/// own cap. What a bundle packs and what a media directory holds, one walk.
pub(crate) fn collect_dir(root: &FsPath) -> Result<Vec<MediaFile>, String> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut total = 0usize;
    walk(root, root, &mut files, &mut total)?;
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(files)
}

/// One file a walk found: its path under the root it walked, and its bytes.
pub(crate) struct MediaFile {
    pub(crate) relative: String,
    pub(crate) bytes: Vec<u8>,
}

fn walk(
    root: &FsPath,
    dir: &FsPath,
    files: &mut Vec<MediaFile>,
    total: &mut usize,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, files, total)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_VIDEO_BYTES {
            return Err(format!("media `{}` is too large", path.display()));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "a media path left its owner".to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        crate::workspace::ride::bundle::safe_relative(&relative)?;
        let bytes = std::fs::read(&path).map_err(|err| err.to_string())?;
        *total = total
            .checked_add(bytes.len())
            .ok_or_else(|| "the bundle is too large".to_string())?;
        files.push(MediaFile { relative, bytes });
    }
    Ok(())
}

fn read_head(path: &FsPath) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head)?;
    head.truncate(read);
    Ok(head)
}

/// What a file's first bytes say it is, by magic number: the same sniffing the
/// agent module writes with, so a client and the daemon never disagree.
fn media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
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

fn parse_range(raw: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let Some(spec) = text.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    let Some((start, end)) = spec.split_once('-') else {
        return Ok(None);
    };
    if start.is_empty() {
        let Ok(last) = end.trim().parse::<u64>() else {
            return Ok(None);
        };
        if last == 0 || len == 0 {
            return Err(());
        }
        return Ok(Some((len.saturating_sub(last), len - 1)));
    }
    let Ok(start) = start.trim().parse::<u64>() else {
        return Ok(None);
    };
    if start >= len {
        return Err(());
    }
    let end = if end.trim().is_empty() {
        len - 1
    } else {
        let Ok(end) = end.trim().parse::<u64>() else {
            return Ok(None);
        };
        end.min(len - 1)
    };
    if end < start {
        return Err(());
    }
    Ok(Some((start, end)))
}

fn io_response(err: std::io::Error) -> ServerResponse {
    if err.kind() == std::io::ErrorKind::NotFound {
        ServerResponse::text(404, "media file not found")
    } else {
        ServerResponse::text(500, err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The URL a caller names must not step out of the owner's media
    /// directory: a ranged read is served off the daemon's own filesystem, so a
    /// `..` or an absolute path would read any file it can.
    #[test]
    fn a_media_path_may_not_climb_out() {
        for bad in [
            "../config.json",
            "images/../../config.json",
            "/etc/passwd",
            "..",
            ".",
            "",
            "images//x.png",
            "C:/x",
            "media\\..\\x",
        ] {
            assert!(unsafe_relative(bad).is_some(), "`{bad}` must be refused");
        }
    }

    #[test]
    fn a_plain_relative_media_path_is_allowed() {
        for good in ["images/abc.png", "avatars/x.webp", "a/b/c.jpg"] {
            assert!(unsafe_relative(good).is_none(), "`{good}` must be served");
        }
    }
}
