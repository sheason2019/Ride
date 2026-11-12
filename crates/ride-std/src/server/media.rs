//! Media files, served and uploaded by path.

use crate::client::cache::Cache;
use crate::client::http::header_value;
use crate::client::http::{ApiError, ServeError, ServerResponse, Session};
use crate::workspace::Ride;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStat {
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
}

pub(crate) async fn handle_post_media(
    workspace: &Ride,
    context: &str,
    path: &str,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    if body.len() > crate::workspace::MAX_MEDIA_BYTES {
        return Ok(ServerResponse::text(413, "media file is too large"));
    }
    let relative = path.trim_start_matches('/').to_string();
    let owner = workspace.media_owner(context).await?;
    workspace.media_write(&owner, &relative, body).await?;
    Ok(ServerResponse::json(200, &Kept { path: relative }))
}

pub(crate) async fn handle_get_media(
    workspace: &Ride,
    context: &str,
    path: &str,
    headers: &[(String, String)],
) -> ServerResponse {
    let path = path.trim_start_matches('/');
    let owner = match workspace.media_owner(context).await {
        Ok(owner) => owner,
        Err(err) => return ServeError::Domain(err).into_response(),
    };
    let file = match workspace.media_find(&owner, path).await {
        Ok(file) => file,
        Err(crate::workspace::RideError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return ServerResponse::text(404, "media file not found");
        }
        Err(err) => return ServeError::Domain(err).into_response(),
    };
    let len = match std::fs::metadata(&file) {
        Ok(meta) => meta.len(),
        Err(err) => return io_response(err),
    };
    if len > crate::workspace::MAX_VIDEO_BYTES as u64 {
        return ServerResponse::text(413, "media file is too large");
    }
    let media_type = match read_head(&file) {
        Ok(head) => crate::workspace::media_type(&head).unwrap_or("application/octet-stream"),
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

fn read_head(path: &FsPath) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head)?;
    head.truncate(read);
    Ok(head)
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

#[derive(Debug, Clone)]
pub struct Media {
    session: Arc<Session>,
    cache: Cache,
}

impl Media {
    pub(crate) fn new(session: Arc<Session>, cache: Cache) -> Self {
        Self { session, cache }
    }

    pub async fn read(&self, context: &str, path: &str) -> Result<Vec<u8>, ApiError> {
        let kept = self.path(context, path).await?;
        std::fs::read(&kept).map_err(|err| ApiError::Other(format!("{}: {err}", kept.display())))
    }

    pub async fn path(&self, context: &str, path: &str) -> Result<PathBuf, ApiError> {
        let relative = path.trim_start_matches('/');
        let kept = self
            .cache
            .media(context, relative)
            .ok_or_else(|| ApiError::Other(format!("not a media path: {path}")))?;
        if std::fs::metadata(&kept).is_ok() {
            return Ok(kept);
        }
        let remote = route(context, relative);
        self.session.download(&remote, &kept).await?;
        Ok(kept)
    }
}

pub(crate) fn route(context: &str, path: &str) -> String {
    format!("/api/media/{}/{}", encode(context), encode_path(path))
}

fn encode_path(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
