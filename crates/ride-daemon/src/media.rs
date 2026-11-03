//! Media files, served by path: a conversation names an owner and a path
//! under that owner's directory, and the daemon answers the bytes. Session
//! auth is the same cookie every other route uses, so a browser's image tag
//! and a native client's fetch reach it alike.

use crate::cache::Cache;
use crate::http::{ApiError, ServeError, Session};
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use bytes::Bytes;
use ride_runtime::Ride;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// What the daemon knows about one media file: the pixels of an image, and
/// the bytes of any file, as a record reports them with the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStat {
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub bytes: Option<u64>,
}

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/media/{context}/{*path}", get(bytes))
        .route(
            "/api/media/{context}/{*path}",
            post(keep).layer(DefaultBodyLimit::max(ride_runtime::MAX_MEDIA_BYTES)),
        )
}

/// Keeps the bytes a client sends at the path it names, under the media
/// directory `context` owns.
///
/// A client sends a picture ahead of the document that names it: the document
/// holds the reference, never the bytes, so the bytes have to be here before
/// any side reads the reference. The name is the bytes' own hash, so sending
/// the same picture twice writes one file and answers the same path.
async fn keep(
    State(workspace): State<Arc<Ride>>,
    Path((context, path)): Path<(String, String)>,
    body: bytes::Bytes,
) -> Result<Json<Kept>, ServeError> {
    let relative = path.trim_start_matches('/').to_string();
    let owner = workspace.media_owner(&context).await?;
    workspace.media_write(&owner, &relative, &body).await?;
    Ok(Json(Kept { path: relative }))
}

/// What the daemon says it kept: the path under the owner's media directory,
/// which is the path the client sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
}

/// One media file, by the context that owns it and its path under that
/// context's media directory. A range is answered as one, so a player seeks
/// without reading everything before the point it wants.
async fn bytes(
    State(workspace): State<Arc<Ride>>,
    Path((context, path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let path = path.trim_start_matches('/');
    let owner = match workspace.media_owner(&context).await {
        Ok(owner) => owner,
        Err(err) => return ServeError::Domain(err).into_response(),
    };
    let file = match workspace.media_find(&owner, path).await {
        Ok(file) => file,
        Err(ride_runtime::RideError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return (StatusCode::NOT_FOUND, "media file not found").into_response();
        }
        Err(err) => return ServeError::Domain(err).into_response(),
    };
    let len = match tokio::fs::metadata(&file).await {
        Ok(meta) => meta.len(),
        Err(err) => return io_response(err),
    };
    if len > ride_runtime::MAX_VIDEO_BYTES as u64 {
        return (StatusCode::PAYLOAD_TOO_LARGE, "media file is too large").into_response();
    }
    let media_type = match read_head(&file).await {
        Ok(head) => ride_runtime::media_type(&head).unwrap_or("application/octet-stream"),
        Err(err) => return io_response(err),
    };
    let range = match parse_range(headers.get(header::RANGE), len) {
        Ok(range) => range,
        Err(()) => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Body::empty())
                .unwrap_or_else(|err| {
                    (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
                });
        }
    };
    let (start, end) = range.unwrap_or((0, len.saturating_sub(1)));
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, media_type)
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, end.saturating_sub(start) + 1);
    if range.is_some() {
        builder = builder
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    let mut file = match tokio::fs::File::open(&file).await {
        Ok(file) => file,
        Err(err) => return io_response(err),
    };
    if start > 0
        && let Err(err) = file.seek(std::io::SeekFrom::Start(start)).await
    {
        return io_response(err);
    }
    let mut remaining = end.saturating_sub(start) + 1;
    let body = Body::from_stream(async_stream::stream! {
        let mut buf = vec![0u8; 64 * 1024];
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            match file.read(&mut buf[..want]).await {
                Ok(0) => break,
                Ok(read) => {
                    remaining -= read as u64;
                    yield Ok::<Bytes, std::io::Error>(Bytes::copy_from_slice(&buf[..read]));
                }
                Err(err) => {
                    yield Err(err);
                    break;
                }
            }
        }
    });
    builder
        .body(body)
        .unwrap_or_else(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response())
}

/// The first bytes of a file: enough for its media type.
async fn read_head(path: &FsPath) -> std::io::Result<Vec<u8>> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head).await?;
    head.truncate(read);
    Ok(head)
}

/// The byte range a request asks for, if it asks for one: a start, a start
/// and an end, or the last bytes of the file. A range outside the file is
/// refused; anything unrecognised is ignored, as the protocol says.
fn parse_range(raw: Option<&HeaderValue>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Ok(text) = raw.to_str() else {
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
        // A multi-range or malformed spec is not one this server answers;
        // the whole file is a valid answer all the same.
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

fn io_response(err: std::io::Error) -> Response {
    if err.kind() == std::io::ErrorKind::NotFound {
        (StatusCode::NOT_FOUND, "media file not found").into_response()
    } else {
        (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
    }
}

/// What the daemon knows about `path` under `context`'s media directory, read
/// once and kept: its bytes, and an image's pixels beside them. Generated file
/// names are never reused, so the same answer serves every record that names
/// it.
pub(crate) async fn stat(workspace: &Arc<Ride>, context: &str, path: &str) -> Option<MediaStat> {
    static STATS: OnceLock<Mutex<HashMap<String, Option<MediaStat>>>> = OnceLock::new();
    let owner = workspace.media_owner(context).await.ok()?;
    let key = format!("{owner}/{path}");
    let stats = STATS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(held) = stats.lock().unwrap().get(&key).copied() {
        return held;
    }
    let file = workspace.media_find(&owner, path).await.ok()?;
    let bytes = tokio::fs::metadata(&file).await.ok().map(|meta| meta.len());
    let dims = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::task::spawn_blocking(move || image::image_dimensions(file).ok()),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .flatten();
    // A file that is not there has nothing to say; one that is says at least
    // how many bytes it holds.
    let stat = bytes.map(|bytes| MediaStat {
        width: dims.map(|(width, _)| width),
        height: dims.map(|(_, height)| height),
        bytes: Some(bytes),
    });
    stats.lock().unwrap().insert(key, stat);
    stat
}

// ---- the dialing end ----

/// A daemon's media files.
#[derive(Debug, Clone)]
pub struct Media {
    session: Arc<Session>,
    /// The files this client already has, by the context that owns them.
    cache: Cache,
}

impl Media {
    pub(crate) fn new(session: Arc<Session>, cache: Cache) -> Self {
        Self { session, cache }
    }

    /// The bytes of `path` under the media directory `context` names: the
    /// copy this client kept, or the daemon's, which is kept as it comes.
    /// Generated names are never reused, so a copy never goes stale.
    pub async fn read(&self, context: &str, path: &str) -> Result<Vec<u8>, ApiError> {
        let kept = self.path(context, path).await?;
        let path = kept.clone();
        std::fs::read(&path).map_err(|err| ApiError::Other(format!("{}: {err}", path.display())))
    }

    /// The file `path` names under `context`, kept in this client's cache:
    /// read from there when it is, fetched and written back when it is not.
    pub async fn path(&self, context: &str, path: &str) -> Result<PathBuf, ApiError> {
        let relative = path.trim_start_matches('/');
        let kept = self
            .cache
            .media(context, relative)
            .ok_or_else(|| ApiError::Other(format!("not a media path: {path}")))?;
        if tokio::fs::metadata(&kept).await.is_ok() {
            return Ok(kept);
        }
        let remote = route(context, relative);
        self.session.download(&remote, &kept).await?;
        Ok(kept)
    }
}

/// The route a media file is read from and sent to, by the context that owns
/// it and its path under that context's directory.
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
