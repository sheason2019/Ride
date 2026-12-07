use std::future::Future;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use tauri::http::StatusCode;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::{
    ByteRange, allowed_origin, mime_for_path, parse_range_header, percent_decode,
    resolve_confined_file,
};

const MAX_REQUEST_LINE_BYTES: usize = 8192;
const MAX_HEADER_COUNT: usize = 64;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_OPEN_RANGE_BYTES: u64 = 4 * 1024 * 1024;

pub type BoxMediaFuture<'a> = Pin<Box<dyn Future<Output = Option<PathBuf>> + Send + 'a>>;
pub type MediaResolver = Arc<dyn Fn(String, String) -> BoxMediaFuture<'static> + Send + Sync>;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MediaProxyInfo {
    pub base_url: String,
    pub token: String,
}

pub struct MediaProxyServer {
    pub info: MediaProxyInfo,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MediaProxyServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn generate_session_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn start_media_proxy(resolver: MediaResolver) -> std::io::Result<MediaProxyServer> {
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    std_listener.set_nonblocking(true)?;
    let addr: SocketAddr = std_listener.local_addr()?;
    let listener = TcpListener::from_std(std_listener)?;
    let token = generate_session_token();
    let info = MediaProxyInfo {
        base_url: format!("http://127.0.0.1:{}", addr.port()),
        token: token.clone(),
    };
    let expected_token = Arc::<str>::from(token);

    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _peer)) = listener.accept().await else {
                break;
            };
            let resolver = Arc::clone(&resolver);
            let expected = Arc::clone(&expected_token);
            tokio::spawn(async move {
                let _ = handle_connection(stream, expected, resolver).await;
            });
        }
    });

    Ok(MediaProxyServer { info, task })
}

pub fn directory_resolver(root: PathBuf) -> MediaResolver {
    Arc::new(move |scope: String, rel: String| {
        let root = root.clone();
        Box::pin(async move {
            let scope_dir = root.join(scope);
            resolve_confined_file(&scope_dir, &rel).ok()
        })
    })
}

async fn handle_connection(
    stream: TcpStream,
    expected_token: Arc<str>,
    resolver: MediaResolver,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line).await?;
    if n == 0 || request_line.len() > MAX_REQUEST_LINE_BYTES {
        return Ok(());
    }
    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let _version = parts.next().unwrap_or("");

    let mut headers = tauri::http::HeaderMap::new();
    for _ in 0..MAX_HEADER_COUNT {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).await?;
        if bytes == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, val)) = line.trim_end_matches(['\r', '\n']).split_once(':')
            && let (Ok(hname), Ok(hval)) = (
                tauri::http::header::HeaderName::from_bytes(name.trim().as_bytes()),
                tauri::http::HeaderValue::from_str(val.trim()),
            )
        {
            headers.insert(hname, hval);
        }
    }

    let origin = allowed_origin(&headers);
    let mut socket = reader.into_inner();

    if method == "OPTIONS" {
        return write_simple_response(&mut socket, StatusCode::NO_CONTENT, origin, None).await;
    }
    if method != "GET" && method != "HEAD" {
        return write_simple_response(
            &mut socket,
            StatusCode::METHOD_NOT_ALLOWED,
            origin,
            Some(("Allow", "GET, HEAD, OPTIONS")),
        )
        .await;
    }

    let (raw_path, raw_query) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    if !is_authorized(raw_query, &headers, &expected_token) {
        return write_simple_response(&mut socket, StatusCode::UNAUTHORIZED, origin, None).await;
    }

    let (scope, rel_path) = match parse_proxy_path(raw_path) {
        Ok(pair) => pair,
        Err(status) => return write_simple_response(&mut socket, status, origin, None).await,
    };

    let Some(file_path) = resolver(scope, rel_path).await else {
        return write_simple_response(&mut socket, StatusCode::NOT_FOUND, origin, None).await;
    };

    serve_proxy_file(&mut socket, method == "HEAD", &headers, &file_path, origin).await
}

fn is_authorized(query: &str, headers: &tauri::http::HeaderMap, expected: &str) -> bool {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "token"
            && let Some(decoded) = percent_decode(v)
            && constant_time_eq(&decoded, expected)
        {
            return true;
        }
    }
    if let Some(auth) = headers
        .get(tauri::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(bearer) = auth.strip_prefix("Bearer ")
        && constant_time_eq(bearer.trim(), expected)
    {
        return true;
    }
    if let Some(tok) = headers.get("x-ride-token").and_then(|v| v.to_str().ok())
        && constant_time_eq(tok.trim(), expected)
    {
        return true;
    }
    false
}

fn parse_proxy_path(raw_path: &str) -> Result<(String, String), StatusCode> {
    let trimmed = raw_path.trim_start_matches('/');
    let (raw_scope, raw_rel) = trimmed.split_once('/').ok_or(StatusCode::NOT_FOUND)?;
    if raw_rel.split(['/', '\\']).any(|seg| {
        let lower = seg.to_ascii_lowercase();
        matches!(lower.as_str(), ".." | "%2e." | ".%2e" | "%2e%2e")
    }) {
        return Err(StatusCode::FORBIDDEN);
    }
    let scope = percent_decode(raw_scope).ok_or(StatusCode::BAD_REQUEST)?;
    let rel = percent_decode(raw_rel).ok_or(StatusCode::BAD_REQUEST)?;
    if !super::is_safe_segment(&scope) {
        return Err(StatusCode::FORBIDDEN);
    }
    if rel.is_empty() || rel.contains("..") || rel.contains('\\') || rel.contains('\0') {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok((scope, rel))
}

async fn serve_proxy_file(
    socket: &mut TcpStream,
    head_only: bool,
    headers: &tauri::http::HeaderMap,
    file_path: &Path,
    origin: &str,
) -> std::io::Result<()> {
    let Ok(mut file) = tokio::fs::File::open(file_path).await else {
        return write_simple_response(socket, StatusCode::NOT_FOUND, origin, None).await;
    };
    let Ok(meta) = file.metadata().await else {
        return write_simple_response(socket, StatusCode::INTERNAL_SERVER_ERROR, origin, None)
            .await;
    };
    if !meta.is_file() {
        return write_simple_response(socket, StatusCode::NOT_FOUND, origin, None).await;
    }
    let total_len = meta.len();
    let mime = mime_for_path(file_path);

    if let Some(range_header) = headers.get(tauri::http::header::RANGE) {
        let Ok(raw_range) = range_header.to_str() else {
            return write_416(socket, total_len, origin).await;
        };
        let Ok(range) = parse_range_header(raw_range) else {
            return write_416(socket, total_len, origin).await;
        };
        if total_len == 0 {
            return write_416(socket, 0, origin).await;
        }
        let (start, end) = match resolve_bounds(range, total_len) {
            Some(bounds) => bounds,
            None => return write_416(socket, total_len, origin).await,
        };
        let slice_len = end - start + 1;
        let head = format!(
            "HTTP/1.1 206 Partial Content\r\n\
             Content-Type: {mime}\r\n\
             Content-Length: {slice_len}\r\n\
             Accept-Ranges: bytes\r\n\
             Content-Range: bytes {start}-{end}/{total_len}\r\n\
             Cache-Control: private, max-age=3600\r\n\
             Access-Control-Allow-Origin: {origin}\r\n\
             X-Content-Type-Options: nosniff\r\n\
             Connection: close\r\n\r\n"
        );
        socket.write_all(head.as_bytes()).await?;
        if !head_only {
            file.seek(SeekFrom::Start(start)).await?;
            stream_file_range(socket, &mut file, slice_len).await?;
        }
        return socket.flush().await;
    }

    let head = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {mime}\r\n\
         Content-Length: {total_len}\r\n\
         Accept-Ranges: bytes\r\n\
         Cache-Control: private, max-age=3600\r\n\
         Access-Control-Allow-Origin: {origin}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n"
    );
    socket.write_all(head.as_bytes()).await?;
    if !head_only && total_len > 0 {
        stream_file_range(socket, &mut file, total_len).await?;
    }
    socket.flush().await
}

fn resolve_bounds(range: ByteRange, total_len: u64) -> Option<(u64, u64)> {
    match range {
        ByteRange::Span { start, end } => {
            (start < total_len).then(|| (start, end.min(total_len - 1)))
        }
        ByteRange::From { start } => (start < total_len).then(|| {
            let capped_end = start
                .saturating_add(MAX_OPEN_RANGE_BYTES - 1)
                .min(total_len - 1);
            (start, capped_end)
        }),
        ByteRange::Suffix { len } => {
            let start = total_len.saturating_sub(len);
            Some((start, total_len - 1))
        }
    }
}

async fn stream_file_range(
    socket: &mut TcpStream,
    file: &mut tokio::fs::File,
    mut remaining: u64,
) -> std::io::Result<()> {
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let read = file.read(&mut buf[..to_read]).await?;
        if read == 0 {
            break;
        }
        socket.write_all(&buf[..read]).await?;
        remaining -= read as u64;
    }
    Ok(())
}

async fn write_simple_response(
    socket: &mut TcpStream,
    status: StatusCode,
    origin: &str,
    extra: Option<(&str, &str)>,
) -> std::io::Result<()> {
    let reason = status.canonical_reason().unwrap_or("Error");
    let extra_line = extra
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .unwrap_or_default();
    let raw = format!(
        "HTTP/1.1 {} {reason}\r\n\
         Content-Length: 0\r\n\
         Access-Control-Allow-Origin: {origin}\r\n\
         Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
         Access-Control-Allow-Headers: Range, Content-Type, Authorization, X-Ride-Token\r\n\
         {extra_line}\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        status.as_u16()
    );
    socket.write_all(raw.as_bytes()).await?;
    socket.flush().await
}

async fn write_416(socket: &mut TcpStream, total_len: u64, origin: &str) -> std::io::Result<()> {
    let raw = format!(
        "HTTP/1.1 416 Range Not Satisfiable\r\n\
         Content-Length: 0\r\n\
         Content-Range: bytes */{total_len}\r\n\
         Accept-Ranges: bytes\r\n\
         Access-Control-Allow-Origin: {origin}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n"
    );
    socket.write_all(raw.as_bytes()).await?;
    socket.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_media_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-proxy-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("agent-1/uploads")).unwrap();
        std::fs::write(dir.join("agent-1/uploads/clip.mp4"), b"0123456789abcdef").unwrap();
        std::fs::write(dir.join("outside.txt"), b"secret").unwrap();
        dir
    }

    async fn raw_http(base_url: &str, request: &str) -> (u16, String, Vec<u8>) {
        let addr = base_url.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("http header separator");
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let body = raw[split + 4..].to_vec();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, head, body)
    }

    #[tokio::test]
    async fn proxy_enforces_token_auth_and_read_only_methods() {
        let root = temp_media_dir();
        let server = start_media_proxy(directory_resolver(root.clone())).unwrap();
        let base = server.info.base_url.clone();
        let token = server.info.token.clone();

        let (status, _, _) = raw_http(
            &base,
            "GET /agent-1/uploads/clip.mp4 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert_eq!(status, 401);

        let (status, _, _) = raw_http(
            &base,
            "GET /agent-1/uploads/clip.mp4?token=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert_eq!(status, 401);

        let (status, _, _) = raw_http(
            &base,
            &format!(
                "POST /agent-1/uploads/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 405);

        let (status, _, _) = raw_http(
            &base,
            &format!(
                "GET /agent-1/../../outside.txt?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);

        let (status, head, body) = raw_http(
            &base,
            &format!(
                "GET /agent-1/uploads/clip.mp4 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert!(head.contains("Accept-Ranges: bytes"));
        assert_eq!(body, b"0123456789abcdef");

        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn proxy_serves_206_range_and_416_unsatisfiable() {
        let root = temp_media_dir();
        let server = start_media_proxy(directory_resolver(root.clone())).unwrap();
        let base = server.info.base_url.clone();
        let token = server.info.token.clone();

        let (status, head, body) = raw_http(
            &base,
            &format!(
                "GET /agent-1/uploads/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=4-9\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 206);
        assert!(head.contains("Content-Range: bytes 4-9/16"));
        assert!(head.contains("Accept-Ranges: bytes"));
        assert_eq!(body, b"456789");

        let (status, head, body) = raw_http(
            &base,
            &format!(
                "GET /agent-1/uploads/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=12-\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 206);
        assert!(head.contains("Content-Range: bytes 12-15/16"));
        assert_eq!(body, b"cdef");

        let (status, head, body) = raw_http(
            &base,
            &format!(
                "GET /agent-1/uploads/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=-3\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 206);
        assert!(head.contains("Content-Range: bytes 13-15/16"));
        assert_eq!(body, b"def");

        let (status, head, body) = raw_http(
            &base,
            &format!(
                "GET /agent-1/uploads/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=99-120\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 416);
        assert!(head.contains("Content-Range: bytes */16"));
        assert!(body.is_empty());

        let (status, head, body) = raw_http(
            &base,
            &format!(
                "HEAD /agent-1/uploads/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=0-3\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 206);
        assert!(head.contains("Content-Length: 4"));
        assert!(body.is_empty());

        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }
}
