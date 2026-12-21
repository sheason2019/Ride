pub mod mod_scheme;

use std::path::{Component, Path, PathBuf};

use tauri::http::{HeaderMap, HeaderValue, Request, Response, StatusCode, header};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUriTarget {
    pub scope: String,
    pub rel_path: String,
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

pub fn serve_static_file(
    request: &Request<Vec<u8>>,
    file_path: &Path,
    extra_headers: &[(&str, &str)],
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    if request.method() == tauri::http::Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .body(Vec::new())
            .unwrap_or_else(|_| Response::new(Vec::new()));
    }
    let Ok(buf) = std::fs::read(file_path) else {
        return status_response(StatusCode::NOT_FOUND, origin);
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_path(file_path))
        .header(header::CONTENT_LENGTH, buf.len().to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .header("X-Content-Type-Options", "nosniff");
    for (name, value) in extra_headers {
        if let Ok(val) = HeaderValue::from_str(value) {
            builder = builder.header(*name, val);
        }
    }
    builder
        .body(buf)
        .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR, origin))
}

pub fn status_response(status: StatusCode, origin: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .header("X-Content-Type-Options", "nosniff")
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
        ] {
            let target = parse_scheme_target(uri, scheme).unwrap_or_else(|s| panic!("{uri}: {s}"));
            assert_eq!(target.scope, scope, "uri={uri}");
            assert_eq!(target.rel_path, "", "uri={uri}");
        }

        for uri in [
            "ride-mod://localhost",
            "ride-mod://localhost/",
            "https://ride-mod.localhost/",
            "http://ride-mod.localhost",
        ] {
            assert_eq!(
                parse_scheme_target(uri, "ride-mod"),
                Err(StatusCode::FORBIDDEN),
                "uri={uri}"
            );
        }
    }
}
