//! Native WASIp3 HTTP client used by AI streaming and daemon sessions.
//!
//! The host links `wasi:http@0.3.0` directly; requests never travel over the
//! kernel bus. The three primitives here replace the old internal HTTP/SSE
//! routes.

use serde_json::Value;

#[cfg(target_arch = "wasm32")]
use bytes::Bytes;
#[cfg(target_arch = "wasm32")]
use futures::StreamExt;
#[cfg(target_arch = "wasm32")]
use futures::stream::BoxStream;
#[cfg(target_arch = "wasm32")]
use wit_bindgen::rt::async_support::{FutureReader, FutureWriter, StreamResult};

#[cfg(target_arch = "wasm32")]
use crate::wasi::http::client;
#[cfg(target_arch = "wasm32")]
use crate::wasi::http::types::{ErrorCode, Fields, Method, Request, Response, Scheme};

/// Payload sent to the native HTTP client for one SSE request.
#[derive(Debug, Clone)]
pub struct HttpSseRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[cfg(target_arch = "wasm32")]
const FORBIDDEN_HEADERS: &[&str] = &[
    "connection",
    "host",
    "http2-settings",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
];

#[cfg(target_arch = "wasm32")]
fn fields(headers: &[(String, String)]) -> Result<Fields, String> {
    let fields = Fields::new();
    for (name, value) in headers {
        if FORBIDDEN_HEADERS
            .iter()
            .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
        {
            continue;
        }
        fields
            .append(name, value.as_bytes())
            .map_err(|err| format!("invalid header `{name}`: {err:?}"))?;
    }
    Ok(fields)
}

#[cfg(target_arch = "wasm32")]
fn set_content_length(headers: &mut Vec<(String, String)>, length: Option<usize>) {
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-length"));
    if let Some(length) = length {
        headers.push(("content-length".into(), length.to_string()));
    }
}

#[cfg(target_arch = "wasm32")]
fn method(name: &str) -> Method {
    match name.to_ascii_lowercase().as_str() {
        "get" => Method::Get,
        "head" => Method::Head,
        "post" => Method::Post,
        "put" => Method::Put,
        "delete" => Method::Delete,
        "connect" => Method::Connect,
        "options" => Method::Options,
        "trace" => Method::Trace,
        "patch" => Method::Patch,
        other => Method::Other(other.to_string()),
    }
}

#[cfg(target_arch = "wasm32")]
fn authority(url: &url::Url) -> Result<String, String> {
    let host = url.host_str().ok_or("url has no host")?;
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Ok(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

#[cfg(target_arch = "wasm32")]
fn path_with_query(url: &url::Url) -> String {
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    match url.query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_string(),
    }
}

#[cfg(target_arch = "wasm32")]
fn configure(request: &mut Request, url: &url::Url, name: &str) -> Result<(), String> {
    let scheme = match url.scheme() {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        other => Scheme::Other(other.to_string()),
    };
    request
        .set_method(&method(name))
        .map_err(|()| format!("invalid method `{name}`"))?;
    request
        .set_scheme(Some(&scheme))
        .map_err(|()| format!("invalid scheme for `{url}`"))?;
    request
        .set_authority(Some(&authority(url)?))
        .map_err(|()| format!("invalid authority for `{url}`"))?;
    request
        .set_path_with_query(Some(&path_with_query(url)))
        .map_err(|()| format!("invalid path for `{url}`"))?;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn trailers() -> (
    FutureWriter<Result<Option<Fields>, ErrorCode>>,
    FutureReader<Result<Option<Fields>, ErrorCode>>,
) {
    crate::wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None))
}

#[cfg(target_arch = "wasm32")]
fn error(code: ErrorCode) -> String {
    format!("{code:?}")
}

/// Performs one request and returns its status, headers, and complete body.
#[cfg(target_arch = "wasm32")]
pub async fn request(
    name: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let url = url::Url::parse(url).map_err(|err| format!("invalid url: {err}"))?;
    let mut headers = headers.to_vec();
    let body = body.filter(|body| !body.is_empty());
    match &body {
        Some(body) => set_content_length(&mut headers, Some(body.len())),
        None => {
            if matches!(name.to_ascii_uppercase().as_str(), "POST" | "PUT" | "PATCH")
                && !headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            {
                headers.push(("content-length".into(), "0".into()));
            }
        }
    }
    let fields = fields(&headers)?;
    let (body_rx, trailers_rx) = match body {
        Some(body) => {
            let (mut body_tx, body_rx) = crate::wit_stream::new::<u8>();
            let (trailers_tx, trailers_rx) = trailers();
            crate::platform::rt::spawn(async move {
                let _ = body_tx.write_all(body).await;
                drop(body_tx);
                let _ = trailers_tx.write(Ok(None)).await;
            });
            (Some(body_rx), trailers_rx)
        }
        None => {
            let (trailers_tx, trailers_rx) = trailers();
            drop(trailers_tx);
            (None, trailers_rx)
        }
    };
    let (mut request, transmitted) = Request::new(fields, body_rx, trailers_rx, None);
    configure(&mut request, &url, name)?;
    let response = client::send(request).await.map_err(error)?;
    let status = response.get_status_code();
    let out_headers = response
        .get_headers()
        .copy_all()
        .into_iter()
        .map(|(name, value)| (name, String::from_utf8_lossy(&value).into_owned()))
        .collect();
    let (res_tx, res_rx) = crate::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut body_rx, resp_trailers_rx) = Response::consume_body(response, res_rx);
    let mut body = Vec::new();
    loop {
        let (result, chunk) = body_rx.read(Vec::with_capacity(16384)).await;
        body.extend_from_slice(&chunk);
        if matches!(result, StreamResult::Dropped) {
            break;
        }
    }
    let _ = res_tx.write(Ok(())).await;
    drop(resp_trailers_rx);
    drop(transmitted);
    Ok((status, out_headers, body))
}

/// Streams `chunks` as a request body and returns the response status and body.
#[cfg(target_arch = "wasm32")]
pub async fn post_stream(
    url: &str,
    headers: &[(String, String)],
    mut chunks: BoxStream<'static, Result<Bytes, std::io::Error>>,
) -> Result<(u16, Vec<u8>), String> {
    let url = url::Url::parse(url).map_err(|err| format!("invalid url: {err}"))?;
    let mut headers = headers.to_vec();
    set_content_length(&mut headers, None);
    let fields = fields(&headers)?;
    let (mut body_tx, body_rx) = crate::wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) = trailers();
    let (mut request, transmitted) = Request::new(fields, Some(body_rx), trailers_rx, None);
    configure(&mut request, &url, "POST")?;
    crate::platform::rt::spawn(async move {
        while let Some(Ok(chunk)) = chunks.next().await {
            if chunk.is_empty() {
                continue;
            }
            if !body_tx.write_all(chunk.to_vec()).await.is_empty() {
                break;
            }
        }
        drop(body_tx);
        let _ = trailers_tx.write(Ok(None)).await;
    });
    let response = client::send(request).await.map_err(error)?;
    let status = response.get_status_code();
    let (res_tx, res_rx) = crate::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut body_rx, resp_trailers_rx) = Response::consume_body(response, res_rx);
    let mut body = Vec::new();
    loop {
        let (result, chunk) = body_rx.read(Vec::with_capacity(16384)).await;
        body.extend_from_slice(&chunk);
        if matches!(result, StreamResult::Dropped) {
            break;
        }
    }
    let _ = res_tx.write(Ok(())).await;
    drop(resp_trailers_rx);
    drop(transmitted);
    Ok((status, body))
}

/// Streams SSE `data:` payloads from one provider request.
#[cfg(target_arch = "wasm32")]
pub fn sse_stream(req: HttpSseRequest) -> BoxStream<'static, Result<String, String>> {
    Box::pin(async_stream::try_stream! {
        let url = url::Url::parse(&req.url).map_err(|err| format!("invalid url: {err}"))?;
        let mut headers = req.headers.clone();
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("content-type".into(), "application/json".into()));
        }
        let body = serde_json::to_vec(&req.body).map_err(|err| err.to_string())?;
        set_content_length(&mut headers, Some(body.len()));
        let fields = fields(&headers)?;
        let (mut body_tx, body_rx) = crate::wit_stream::new::<u8>();
        let (trailers_tx, trailers_rx) = trailers();
        let (mut request, transmitted) = Request::new(fields, Some(body_rx), trailers_rx, None);
        configure(&mut request, &url, "POST")?;
        crate::platform::rt::spawn(async move {
            let _ = body_tx.write_all(body).await;
            drop(body_tx);
            let _ = trailers_tx.write(Ok(None)).await;
        });
        let response = client::send(request).await.map_err(error)?;
        let status = response.get_status_code();
        let (res_tx, res_rx) = crate::wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
        let (mut body_rx, resp_trailers_rx) = Response::consume_body(response, res_rx);
        if !(200..300).contains(&status) {
            let mut text = Vec::new();
            loop {
                let (result, chunk) = body_rx.read(Vec::with_capacity(16384)).await;
                text.extend_from_slice(&chunk);
                if matches!(result, StreamResult::Dropped) {
                    break;
                }
            }
            let _ = res_tx.write(Ok(())).await;
            drop(resp_trailers_rx);
            drop(transmitted);
            Err(format!("HTTP {status}: {}", String::from_utf8_lossy(&text)))?;
        } else {
            let mut pending = Vec::new();
            loop {
                let (result, chunk) = body_rx.read(Vec::with_capacity(16384)).await;
                pending.extend_from_slice(&chunk);
                while let Some((end, delimiter)) = sse_boundary(&pending) {
                    let event = pending[..end].to_vec();
                    pending.drain(..end + delimiter);
                    if let Some(data) = sse_data(&event) {
                        yield data;
                    }
                }
                if matches!(result, StreamResult::Dropped) {
                    break;
                }
            }
            let _ = res_tx.write(Ok(())).await;
            drop(resp_trailers_rx);
            drop(transmitted);
            if let Some(data) = sse_data(&pending) {
                yield data;
            }
        }
    })
}

fn sse_boundary(bytes: &[u8]) -> Option<(usize, usize)> {
    let crlf = bytes.windows(4).position(|window| window == b"\r\n\r\n");
    let lf = bytes.windows(2).position(|window| window == b"\n\n");
    let cr = bytes.windows(2).position(|window| window == b"\r\r");
    let candidates = [
        crlf.map(|index| (index, 4)),
        lf.map(|index| (index, 2)),
        cr.map(|index| (index, 2)),
    ];
    candidates
        .into_iter()
        .flatten()
        .min_by_key(|(index, _)| *index)
}

fn sse_data(event: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(event);
    let data: Vec<&str> = text
        .split('\n')
        .filter_map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let value = line.strip_prefix("data:")?;
            Some(value.strip_prefix(' ').unwrap_or(value))
        })
        .collect();
    if data.is_empty() {
        None
    } else {
        Some(data.join("\n"))
    }
}

/// The native test runtime speaks HTTP through reqwest, not the WIT host.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::{HttpSseRequest, sse_boundary, sse_data};
    use bytes::Bytes;
    use futures::stream::BoxStream;
    use futures::{StreamExt, TryStreamExt};

    fn client() -> reqwest::Client {
        reqwest::Client::new()
    }

    fn apply_headers(
        mut builder: reqwest::RequestBuilder,
        headers: &[(String, String)],
    ) -> reqwest::RequestBuilder {
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        builder
    }

    pub async fn request(
        name: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
        let method = reqwest::Method::from_bytes(name.as_bytes())
            .map_err(|err| format!("invalid method: {err}"))?;
        let mut builder = client().request(method, url);
        builder = apply_headers(builder, headers);
        if let Some(body) = body.filter(|body| !body.is_empty()) {
            builder = builder.body(body);
        }
        let response = builder.send().await.map_err(|err| err.to_string())?;
        let status = response.status().as_u16();
        let out_headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    value.to_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let body = response.bytes().await.map_err(|err| err.to_string())?;
        Ok((status, out_headers, body.to_vec()))
    }

    pub async fn post_stream(
        url: &str,
        headers: &[(String, String)],
        chunks: BoxStream<'static, Result<Bytes, std::io::Error>>,
    ) -> Result<(u16, Vec<u8>), String> {
        let body = chunks
            .map_ok(|chunk| chunk.to_vec())
            .try_concat()
            .await
            .map_err(|err| err.to_string())?;
        let mut builder = client().post(url);
        builder = apply_headers(builder, headers);
        let response = builder
            .body(body)
            .send()
            .await
            .map_err(|err| err.to_string())?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|err| err.to_string())?;
        Ok((status, body.to_vec()))
    }

    pub fn sse_stream(req: HttpSseRequest) -> BoxStream<'static, Result<String, String>> {
        Box::pin(async_stream::try_stream! {
            let mut builder = client().post(&req.url);
            builder = apply_headers(builder, &req.headers);
            if !req
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            {
                builder = builder.header("content-type", "application/json");
            }
            let body = serde_json::to_vec(&req.body).map_err(|err| err.to_string())?;
            let response = builder.body(body).send().await.map_err(|err| err.to_string())?;
            let status = response.status().as_u16();
            let mut stream = response.bytes_stream();
            if !(200..300).contains(&status) {
                let mut text = Vec::new();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|err| err.to_string())?;
                    text.extend_from_slice(&chunk);
                }
                Err(format!("HTTP {status}: {}", String::from_utf8_lossy(&text)))?;
            }
            let mut pending = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|err| err.to_string())?;
                pending.extend_from_slice(&chunk);
                while let Some((end, delimiter)) = sse_boundary(&pending) {
                    let event = pending[..end].to_vec();
                    pending.drain(..end + delimiter);
                    if let Some(data) = sse_data(&event) {
                        yield data;
                    }
                }
            }
            if let Some(data) = sse_data(&pending) {
                yield data;
            }
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{post_stream, request, sse_stream};
