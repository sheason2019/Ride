pub mod media_proxy;
pub mod media_scheme;
pub mod mod_scheme;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use tauri::http::{HeaderMap, HeaderValue, Request, Response, StatusCode, header};

/// Maximum single chunk served per `Range` request when an open-ended range is
/// requested on a large file (4 MiB), ensuring bounded memory usage.
const MAX_OPEN_RANGE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUriTarget {
    pub scope: String,
    pub rel_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    Span { start: u64, end: u64 },
    From { start: u64 },
    Suffix { len: u64 },
}

/// Parses `<scheme>://<scope>/<rel>` (Apple/Linux direct), the
/// `http(s)://<scheme>.localhost/<scope>/<rel>` workaround form, and
/// `<scheme>://localhost/<scope>/<rel>`: Wry reverts the workaround URL to
/// this canonical form (host `localhost`) before handing it to the handler
/// on Android/Windows, so there the first path segment is the scope.
pub fn parse_scheme_target(uri: &str, scheme: &str) -> Result<ParsedUriTarget, StatusCode> {
    if contains_raw_traversal(uri) {
        return Err(StatusCode::FORBIDDEN);
    }
    let parsed = url::Url::parse(uri).map_err(|_| StatusCode::BAD_REQUEST)?;
    let localhost_host = format!("{scheme}.localhost");

    fn split_first_segment(trimmed: &str) -> (String, String) {
        match trimmed.split_once('/') {
            Some((first, rest)) => (first.to_string(), rest.to_string()),
            None => (trimmed.to_string(), String::new()),
        }
    }

    let (scope, raw_rel) = if parsed.scheme() == scheme {
        let host = parsed.host_str().unwrap_or_default();
        let trimmed = parsed.path().trim_start_matches('/');
        if host == "localhost" {
            split_first_segment(trimmed)
        } else {
            (host.to_string(), trimmed.to_string())
        }
    } else if (parsed.scheme() == "https" || parsed.scheme() == "http")
        && parsed.host_str() == Some(localhost_host.as_str())
    {
        split_first_segment(parsed.path().trim_start_matches('/'))
    } else {
        return Err(StatusCode::BAD_REQUEST);
    };

    if scope.is_empty() || !is_safe_segment(&scope) {
        return Err(StatusCode::FORBIDDEN);
    }

    let decoded = percent_decode(&raw_rel).ok_or(StatusCode::BAD_REQUEST)?;
    Ok(ParsedUriTarget {
        scope,
        rel_path: decoded,
    })
}

fn contains_raw_traversal(uri: &str) -> bool {
    let without_query = uri.split(['?', '#']).next().unwrap_or(uri);
    let after_scheme = without_query
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(without_query);
    let raw_path = after_scheme
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    raw_path.split(['/', '\\']).any(|seg| {
        let lower = seg.to_ascii_lowercase();
        matches!(lower.as_str(), ".." | "%2e." | ".%2e" | "%2e%2e")
    })
}

pub fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

/// Normalizes a relative asset path, rejecting traversal (`..`), drive prefixes,
/// backslashes, and null bytes, then verifies the canonical path remains inside `root`.
pub fn resolve_confined_file(root: &Path, rel_path: &str) -> Result<PathBuf, StatusCode> {
    if rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut clean = PathBuf::new();
    for component in Path::new(rel_path).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(StatusCode::FORBIDDEN);
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    let canon_root = root.canonicalize().map_err(|_| StatusCode::NOT_FOUND)?;
    let candidate = canon_root.join(&clean);
    let canon_target = candidate
        .canonicalize()
        .map_err(|_| StatusCode::NOT_FOUND)?;
    if !canon_target.starts_with(&canon_root) {
        return Err(StatusCode::FORBIDDEN);
    }
    if !canon_target.is_file() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(canon_target)
}

pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn mime_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "woff2" => "font/woff2",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub fn parse_range_header(raw: &str) -> Result<ByteRange, StatusCode> {
    let spec = raw
        .strip_prefix("bytes=")
        .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?
        .trim();
    if spec.contains(',') {
        return Err(StatusCode::RANGE_NOT_SATISFIABLE);
    }
    let (start_str, end_str) = spec
        .split_once('-')
        .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?;
    let start_str = start_str.trim();
    let end_str = end_str.trim();

    if start_str.is_empty() {
        let len = end_str
            .parse::<u64>()
            .map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?;
        if len == 0 {
            return Err(StatusCode::RANGE_NOT_SATISFIABLE);
        }
        return Ok(ByteRange::Suffix { len });
    }

    let start = start_str
        .parse::<u64>()
        .map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?;
    if end_str.is_empty() {
        return Ok(ByteRange::From { start });
    }
    let end = end_str
        .parse::<u64>()
        .map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?;
    if end < start {
        return Err(StatusCode::RANGE_NOT_SATISFIABLE);
    }
    Ok(ByteRange::Span { start, end })
}

pub fn allowed_origin(headers: &HeaderMap) -> &'static str {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if origin == "https://tauri.localhost" {
        return "https://tauri.localhost";
    }
    // Android dev builds serve the page over http (see lib.rs) so Vite HMR is not
    // blocked as mixed content.
    if origin == "http://tauri.localhost" {
        return "http://tauri.localhost";
    }
    if origin == "tauri://localhost" {
        return "tauri://localhost";
    }
    // Sandboxed guest iframes (allow-scripts only) have an opaque origin,
    // serialized as "null": their module/CSS subresources load CORS-mode
    // from this protocol, so the allow-origin must be the wildcard.
    if origin == "null" {
        return "*";
    }
    if cfg!(debug_assertions) {
        if origin == "http://localhost:1420" {
            return "http://localhost:1420";
        }
        if origin == "http://127.0.0.1:1420" {
            return "http://127.0.0.1:1420";
        }
    }
    if cfg!(any(windows, target_os = "android")) {
        "https://tauri.localhost"
    } else {
        "tauri://localhost"
    }
}

pub(super) fn options_preflight(origin: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
        .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range, Content-Type")
        .body(Vec::new())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

pub fn serve_file_with_range(
    request: &Request<Vec<u8>>,
    file_path: &Path,
    extra_headers: &[(&str, &str)],
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    if request.method() == tauri::http::Method::OPTIONS {
        return options_preflight(origin);
    }

    let Ok(mut file) = File::open(file_path) else {
        return status_response(StatusCode::NOT_FOUND, origin);
    };
    let Ok(meta) = file.metadata() else {
        return status_response(StatusCode::INTERNAL_SERVER_ERROR, origin);
    };
    let total_len = meta.len();
    let mime = mime_for_path(file_path);

    if let Some(range_header) = request.headers().get(header::RANGE) {
        let Ok(raw_range) = range_header.to_str() else {
            return status_response(StatusCode::RANGE_NOT_SATISFIABLE, origin);
        };
        let range = match parse_range_header(raw_range) {
            Ok(parsed) => parsed,
            Err(status) => return range_unsatisfiable(total_len, origin, status),
        };
        if total_len == 0 {
            return range_unsatisfiable(0, origin, StatusCode::RANGE_NOT_SATISFIABLE);
        }
        let (start, end) = match range {
            ByteRange::Span { start, end } => {
                if start >= total_len {
                    return range_unsatisfiable(
                        total_len,
                        origin,
                        StatusCode::RANGE_NOT_SATISFIABLE,
                    );
                }
                (start, end.min(total_len - 1))
            }
            ByteRange::From { start } => {
                if start >= total_len {
                    return range_unsatisfiable(
                        total_len,
                        origin,
                        StatusCode::RANGE_NOT_SATISFIABLE,
                    );
                }
                let capped_end = start
                    .saturating_add(MAX_OPEN_RANGE_BYTES - 1)
                    .min(total_len - 1);
                (start, capped_end)
            }
            ByteRange::Suffix { len } => {
                let start = total_len.saturating_sub(len);
                (start, total_len - 1)
            }
        };
        let slice_len = (end - start + 1) as usize;
        let mut buf = vec![0u8; slice_len];
        if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut buf).is_err() {
            return status_response(StatusCode::INTERNAL_SERVER_ERROR, origin);
        }
        let mut builder = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, slice_len.to_string())
            .header(header::ACCEPT_RANGES, "bytes")
            .header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total_len}"),
            )
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
            .header("X-Content-Type-Options", "nosniff");
        builder = apply_extra_headers(builder, extra_headers);
        return builder
            .body(buf)
            .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR, origin));
    }

    let mut buf = Vec::with_capacity(total_len as usize);
    if file.read_to_end(&mut buf).is_err() {
        return status_response(StatusCode::INTERNAL_SERVER_ERROR, origin);
    }
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, buf.len().to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .header("X-Content-Type-Options", "nosniff");
    builder = apply_extra_headers(builder, extra_headers);
    builder
        .body(buf)
        .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR, origin))
}

fn apply_extra_headers(
    mut builder: tauri::http::response::Builder,
    extra: &[(&str, &str)],
) -> tauri::http::response::Builder {
    for (name, value) in extra {
        if let Ok(val) = HeaderValue::from_str(value) {
            builder = builder.header(*name, val);
        }
    }
    builder
}

pub fn status_response(status: StatusCode, origin: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .header("X-Content-Type-Options", "nosniff")
        .body(Vec::new())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

fn range_unsatisfiable(total_len: u64, origin: &str, status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_RANGE, format!("bytes */{total_len}"))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .body(Vec::new())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_scheme_target_covers_direct_workaround_and_wry_reverted_forms() {
        for (uri, scheme, scope, rel) in [
            (
                "ride-mod://ride-std/ride-std-chat/index.html",
                "ride-mod",
                "ride-std",
                "ride-std-chat/index.html",
            ),
            (
                "https://ride-mod.localhost/ride-std/ride-std-chat/index.html",
                "ride-mod",
                "ride-std",
                "ride-std-chat/index.html",
            ),
            (
                "http://ride-mod.localhost/ride-std/ride-std-chat/index.html",
                "ride-mod",
                "ride-std",
                "ride-std-chat/index.html",
            ),
            (
                "ride-mod://localhost/ride-std/ride-std-chat/index.html",
                "ride-mod",
                "ride-std",
                "ride-std-chat/index.html",
            ),
            (
                "ride-media://localhost/agent-1/uploads/clip.mp4",
                "ride-media",
                "agent-1",
                "uploads/clip.mp4",
            ),
            (
                "http://ride-media.localhost/agent-1/uploads/clip.mp4",
                "ride-media",
                "agent-1",
                "uploads/clip.mp4",
            ),
            (
                "ride-media://agent-1/uploads/clip.mp4",
                "ride-media",
                "agent-1",
                "uploads/clip.mp4",
            ),
        ] {
            let target = parse_scheme_target(uri, scheme).unwrap_or_else(|s| panic!("{uri}: {s}"));
            assert_eq!(target.scope, scope, "uri={uri}");
            assert_eq!(target.rel_path, rel, "uri={uri}");
        }
    }

    #[test]
    fn allowed_origin_echoes_tauri_origins_and_wildcards_opaque_origin() {
        fn allow(origin: &str) -> String {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
            allowed_origin(&headers).to_string()
        }
        assert_eq!(allow("http://tauri.localhost"), "http://tauri.localhost");
        assert_eq!(allow("https://tauri.localhost"), "https://tauri.localhost");
        assert_eq!(allow("tauri://localhost"), "tauri://localhost");
        assert_eq!(allow("null"), "*");
        if cfg!(debug_assertions) {
            assert_eq!(allow("http://localhost:1420"), "http://localhost:1420");
            assert_eq!(allow("http://127.0.0.1:1420"), "http://127.0.0.1:1420");
        }
    }

    #[test]
    fn parse_scheme_target_handles_scope_only_and_rejects_empty_scope() {
        for (uri, scheme, scope) in [
            ("ride-mod://demo", "ride-mod", "demo"),
            ("ride-mod://demo/", "ride-mod", "demo"),
            ("https://ride-mod.localhost/demo", "ride-mod", "demo"),
            ("http://ride-mod.localhost/demo/", "ride-mod", "demo"),
            ("ride-mod://localhost/demo", "ride-mod", "demo"),
            ("ride-mod://localhost/demo/", "ride-mod", "demo"),
            ("ride-media://localhost/agent-1", "ride-media", "agent-1"),
        ] {
            let target = parse_scheme_target(uri, scheme).unwrap_or_else(|s| panic!("{uri}: {s}"));
            assert_eq!(target.scope, scope, "uri={uri}");
            assert_eq!(target.rel_path, "", "uri={uri}");
        }

        for uri in [
            "ride-mod://localhost",
            "ride-mod://localhost/",
            "ride-media://localhost/",
            "https://ride-mod.localhost/",
            "http://ride-mod.localhost",
        ] {
            let scheme = if uri.contains("ride-media") {
                "ride-media"
            } else {
                "ride-mod"
            };
            assert_eq!(
                parse_scheme_target(uri, scheme),
                Err(StatusCode::FORBIDDEN),
                "uri={uri}"
            );
        }
    }
}
