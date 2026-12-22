//! Streamable HTTP MCP transport built on `wasi:http@0.3.0`.

use crate::wasi::http::client;
use crate::wasi::http::types::{
    ErrorCode, Fields, Method, Request, RequestOptions, Response, Scheme,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use wit_bindgen::rt::async_support::{FutureReader, FutureWriter, StreamResult, spawn_local};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const POST_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(120);
const GET_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(60);
const READ_CHUNK: usize = 16 * 1024;
const SESSION_HEADER: &str = "mcp-session-id";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";

const SKIP_REQUEST_HEADERS: &[&str] = &[
    "connection",
    "content-length",
    "host",
    "http2-settings",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
];

#[derive(Debug, Clone)]
pub(crate) struct HttpEndpoint {
    pub(crate) url: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) session_id: Option<String>,
    pub(crate) protocol_version: Option<String>,
}

impl HttpEndpoint {
    pub(crate) fn new(url: String, headers: BTreeMap<String, String>) -> Self {
        Self {
            url,
            headers,
            session_id: None,
            protocol_version: None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum PostError {
    SessionExpired,
    Http(u16, String),
    Transport(String),
}

impl std::fmt::Display for PostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionExpired => write!(f, "MCP HTTP session expired (404)"),
            Self::Http(status, body) => write!(f, "HTTP {status}: {body}"),
            Self::Transport(msg) => write!(f, "{msg}"),
        }
    }
}

pub(crate) enum GetSseOutcome {
    Unsupported,
    Closed,
}

/// Validates and decomposes an `http://` or `https://` URL into WASI HTTP parts.
pub(crate) fn split_http_url(raw: &str) -> Result<(Scheme, String, String), String> {
    let trimmed = raw.trim();
    let (scheme_raw, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| "url must start with http:// or https://".to_string())?;
    let scheme = match scheme_raw.to_ascii_lowercase().as_str() {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        other => {
            return Err(format!(
                "unsupported scheme `{other}` (expected http or https)"
            ));
        }
    };
    let (authority, path_with_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => match rest.find('?') {
            Some(idx) => (&rest[..idx], rest[idx..].trim_start()),
            None => (rest, "/"),
        },
    };
    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return Err("url has an invalid host".into());
    }
    let path = if path_with_query.starts_with('?') {
        format!("/{path_with_query}")
    } else {
        path_with_query.to_string()
    };
    Ok((scheme, authority.to_string(), path))
}

#[derive(Default)]
pub(crate) struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some((end, sep_len)) = find_event_delimiter(&self.buf) {
            let block = self.buf[..end].to_vec();
            self.buf.drain(..end + sep_len);
            if let Some(data) = extract_event_data(&block) {
                events.push(data);
            }
        }
        events
    }

    pub(crate) fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let tail = std::mem::take(&mut self.buf);
        extract_event_data(&tail)
    }
}

fn find_event_delimiter(buf: &[u8]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for (needle, len) in [(&b"\r\n\r\n"[..], 4), (&b"\n\n"[..], 2), (&b"\r\r"[..], 2)] {
        if let Some(pos) = buf.windows(needle.len()).position(|w| w == needle)
            && best.is_none_or(|(b, _)| pos < b)
        {
            best = Some((pos, len));
        }
    }
    best
}

fn extract_event_data(block: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(block);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with(':') {
            continue;
        }
        if let Some(val) = line.strip_prefix("data:") {
            lines.push(val.strip_prefix(' ').unwrap_or(val));
        }
    }
    if lines.is_empty() {
        None
    } else {
        let joined = lines.join("\n");
        (!joined.trim().is_empty()).then_some(joined)
    }
}

fn nanos(dur: Duration) -> u64 {
    u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX)
}

fn build_options(
    first_byte: Duration,
    between_bytes: Option<Duration>,
) -> Result<RequestOptions, String> {
    let opts = RequestOptions::new();
    opts.set_connect_timeout(Some(nanos(CONNECT_TIMEOUT)))
        .map_err(|err| format!("connect timeout: {err:?}"))?;
    opts.set_first_byte_timeout(Some(nanos(first_byte)))
        .map_err(|err| format!("first-byte timeout: {err:?}"))?;
    opts.set_between_bytes_timeout(between_bytes.map(nanos))
        .map_err(|err| format!("between-bytes timeout: {err:?}"))?;
    Ok(opts)
}

fn build_headers(
    endpoint: &HttpEndpoint,
    accept: &str,
    content_len: Option<usize>,
) -> Result<Fields, String> {
    let fields = Fields::new();
    let mut seen_accept = false;
    let mut seen_content_type = false;
    for (name, value) in &endpoint.headers {
        if SKIP_REQUEST_HEADERS
            .iter()
            .any(|skip| name.eq_ignore_ascii_case(skip))
        {
            continue;
        }
        if name.eq_ignore_ascii_case("accept") {
            seen_accept = true;
        }
        if name.eq_ignore_ascii_case("content-type") {
            seen_content_type = true;
        }
        fields
            .append(name, value.as_bytes())
            .map_err(|err| format!("header `{name}`: {err:?}"))?;
    }
    if !seen_accept {
        fields
            .append("accept", accept.as_bytes())
            .map_err(|err| format!("header `accept`: {err:?}"))?;
    }
    if let Some(len) = content_len {
        if !seen_content_type {
            fields
                .append("content-type", b"application/json")
                .map_err(|err| format!("header `content-type`: {err:?}"))?;
        }
        fields
            .append("content-length", len.to_string().as_bytes())
            .map_err(|err| format!("header `content-length`: {err:?}"))?;
    }
    if let Some(session_id) = endpoint.session_id.as_deref() {
        fields
            .append(SESSION_HEADER, session_id.as_bytes())
            .map_err(|err| format!("header `{SESSION_HEADER}`: {err:?}"))?;
    }
    if let Some(ver) = endpoint.protocol_version.as_deref() {
        fields
            .append(PROTOCOL_HEADER, ver.as_bytes())
            .map_err(|err| format!("header `{PROTOCOL_HEADER}`: {err:?}"))?;
    }
    Ok(fields)
}

fn header_value(fields: &Fields, target: &str) -> Option<String> {
    fields
        .copy_all()
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(target))
        .and_then(|(_, val)| String::from_utf8(val).ok())
}

fn is_event_stream(fields: &Fields) -> bool {
    header_value(fields, "content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
}

async fn send_request(
    method: Method,
    endpoint: &HttpEndpoint,
    accept: &str,
    body: Option<Vec<u8>>,
    first_byte: Duration,
    between_bytes: Option<Duration>,
) -> Result<(Response, FutureReader<Result<(), ErrorCode>>), String> {
    let (scheme, authority, path) = split_http_url(&endpoint.url)?;
    let headers = build_headers(endpoint, accept, body.as_ref().map(Vec::len))?;
    let options = build_options(first_byte, between_bytes)?;
    let (trailers_tx, trailers_rx) =
        crate::wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (req, transmitted) = match body {
        Some(bytes) => {
            let (mut body_tx, body_rx) = crate::wit_stream::new::<u8>();
            let pair = Request::new(headers, Some(body_rx), trailers_rx, Some(options));
            drop(spawn_local(async move {
                let _ = body_tx.write_all(bytes).await;
                drop(body_tx);
                let _ = trailers_tx.write(Ok(None)).await;
            }));
            pair
        }
        None => {
            let pair = Request::new(headers, None, trailers_rx, Some(options));
            drop(spawn_local(async move {
                let _ = trailers_tx.write(Ok(None)).await;
            }));
            pair
        }
    };
    req.set_method(&method)
        .map_err(|()| "failed to set HTTP method".to_string())?;
    req.set_scheme(Some(&scheme))
        .map_err(|()| "failed to set HTTP scheme".to_string())?;
    req.set_authority(Some(&authority))
        .map_err(|()| "failed to set HTTP authority".to_string())?;
    req.set_path_with_query(Some(&path))
        .map_err(|()| "failed to set HTTP path".to_string())?;
    let response = client::send(req)
        .await
        .map_err(|code| format!("{code:?}"))?;
    Ok((response, transmitted))
}

async fn read_body_text(
    response: Response,
    transmitted: FutureReader<Result<(), ErrorCode>>,
) -> Result<String, String> {
    let (res_tx, res_rx) = crate::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut rx, trailers_rx) = Response::consume_body(response, res_rx);
    let mut out = Vec::new();
    loop {
        let (state, chunk) = rx.read(Vec::with_capacity(READ_CHUNK)).await;
        out.extend_from_slice(&chunk);
        if matches!(state, StreamResult::Dropped) {
            break;
        }
    }
    finish_response(res_tx, trailers_rx, transmitted).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn finish_response(
    res_tx: FutureWriter<Result<(), ErrorCode>>,
    trailers_rx: FutureReader<Result<Option<Fields>, ErrorCode>>,
    transmitted: FutureReader<Result<(), ErrorCode>>,
) -> Result<(), String> {
    let _ = res_tx.write(Ok(())).await;
    let trailer_res = trailers_rx.await;
    drop(transmitted);
    match trailer_res {
        Ok(_) => Ok(()),
        Err(code) => Err(format!("{code:?}")),
    }
}

pub(crate) async fn post_message<F>(
    endpoint: &HttpEndpoint,
    message: &Value,
    capture_session: bool,
    mut on_frame: F,
) -> Result<Option<String>, PostError>
where
    F: FnMut(Value),
{
    let body = serde_json::to_vec(message).map_err(|err| PostError::Transport(err.to_string()))?;
    let (response, transmitted) = send_request(
        Method::Post,
        endpoint,
        "application/json, text/event-stream",
        Some(body),
        POST_FIRST_BYTE_TIMEOUT,
        Some(POST_FIRST_BYTE_TIMEOUT),
    )
    .await
    .map_err(PostError::Transport)?;

    let status = response.get_status_code();
    let resp_headers = response.get_headers();
    let sse = is_event_stream(&resp_headers);
    let new_session = capture_session
        .then(|| header_value(&resp_headers, SESSION_HEADER))
        .flatten()
        .filter(|s| !s.trim().is_empty());

    if status == 404 && endpoint.session_id.is_some() {
        let _ = read_body_text(response, transmitted).await;
        return Err(PostError::SessionExpired);
    }
    if !(200..300).contains(&status) {
        let text = read_body_text(response, transmitted)
            .await
            .unwrap_or_default();
        return Err(PostError::Http(status, text));
    }
    if status == 202 || status == 204 {
        let _ = read_body_text(response, transmitted).await;
        return Ok(new_session);
    }
    if sse {
        stream_sse_response(response, transmitted, &mut on_frame)
            .await
            .map_err(PostError::Transport)?;
        return Ok(new_session);
    }
    let text = read_body_text(response, transmitted)
        .await
        .map_err(PostError::Transport)?;
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let parsed: Value = serde_json::from_str(trimmed)
            .map_err(|err| PostError::Transport(format!("invalid MCP JSON response: {err}")))?;
        on_frame(parsed);
    }
    Ok(new_session)
}

async fn stream_sse_response<F: FnMut(Value)>(
    response: Response,
    transmitted: FutureReader<Result<(), ErrorCode>>,
    on_frame: &mut F,
) -> Result<(), String> {
    let (res_tx, res_rx) = crate::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut rx, trailers_rx) = Response::consume_body(response, res_rx);
    let mut parser = SseParser::default();
    loop {
        let (state, chunk) = rx.read(Vec::with_capacity(READ_CHUNK)).await;
        if !chunk.is_empty() {
            for data in parser.feed(&chunk) {
                if let Ok(value) = serde_json::from_str::<Value>(&data) {
                    on_frame(value);
                }
            }
        }
        if matches!(state, StreamResult::Dropped) {
            break;
        }
    }
    if let Some(tail) = parser.finish()
        && let Ok(value) = serde_json::from_str::<Value>(&tail)
    {
        on_frame(value);
    }
    finish_response(res_tx, trailers_rx, transmitted).await
}

pub(crate) async fn open_get_sse<F: FnMut(Value)>(
    endpoint: &HttpEndpoint,
    mut on_frame: F,
) -> Result<GetSseOutcome, String> {
    let (response, transmitted) = send_request(
        Method::Get,
        endpoint,
        "text/event-stream",
        None,
        GET_FIRST_BYTE_TIMEOUT,
        None,
    )
    .await?;
    let status = response.get_status_code();
    let sse = is_event_stream(&response.get_headers());
    if matches!(status, 400 | 405 | 501) || ((200..300).contains(&status) && !sse) {
        let _ = read_body_text(response, transmitted).await;
        return Ok(GetSseOutcome::Unsupported);
    }
    if status == 404 {
        let _ = read_body_text(response, transmitted).await;
        return Err("mcp http session expired (404)".into());
    }
    if !(200..300).contains(&status) {
        let body = read_body_text(response, transmitted)
            .await
            .unwrap_or_default();
        return Err(format!("GET SSE HTTP {status}: {body}"));
    }
    stream_sse_response(response, transmitted, &mut on_frame).await?;
    Ok(GetSseOutcome::Closed)
}

pub(crate) async fn delete_session(endpoint: &HttpEndpoint) {
    if endpoint.session_id.is_none() {
        return;
    }
    if let Ok((response, transmitted)) = send_request(
        Method::Delete,
        endpoint,
        "application/json",
        None,
        Duration::from_secs(10),
        Some(Duration::from_secs(10)),
    )
    .await
    {
        let _ = read_body_text(response, transmitted).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_http_url_validates_scheme_and_authority() {
        let (scheme, auth, path) = split_http_url("https://api.example.com:8443/mcp?v=1").unwrap();
        assert!(matches!(scheme, Scheme::Https));
        assert_eq!(auth, "api.example.com:8443");
        assert_eq!(path, "/mcp?v=1");

        let (scheme, auth, path) = split_http_url("http://127.0.0.1:3000?a=1").unwrap();
        assert!(matches!(scheme, Scheme::Http));
        assert_eq!(auth, "127.0.0.1:3000");
        assert_eq!(path, "/?a=1");

        assert!(split_http_url("ftp://example.com/mcp").is_err());
        assert!(split_http_url("http:///no-host").is_err());
        assert!(split_http_url("not-a-url").is_err());
    }

    #[test]
    fn sse_parser_handles_chunk_splits_comments_and_multiline_data() {
        let mut parser = SseParser::default();
        assert!(parser.feed(b": keepalive\r\n\r\ndata: {\"a\":").is_empty());
        let events = parser.feed(b"1}\r\ndata: line2\r\n\r\n");
        assert_eq!(events, vec!["{\"a\":1}\nline2"]);
        assert!(parser.feed(b"event: message\ndata: {\"b\":2}").is_empty());
        assert_eq!(parser.finish().as_deref(), Some("{\"b\":2}"));
    }
}
