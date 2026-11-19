//! Pure wire helpers shared by both gateways: error payloads, headers,
//! base64 frames, version vectors, JSON streams, and media routes.

use base64::Engine;
use futures::stream::{BoxStream, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
}

pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;

/// A request/response frame carried over the `rpc` connection channel. The
/// body is base64 so binary payloads (media, exports, exec) ride the same link
/// as JSON. `id` correlates a response with its request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: String,
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub const RPC_CHANNEL: &str = "rpc";

/// The refusal a dropped link carries to the requests in flight on it. It is
/// the transport's goodbye, not the daemon's: a client that hears it fails its
/// asking and asks again on the next link, instead of treating the door as
/// shut for good.
pub const LINK_GONE_FAILURE: &str = "link_gone";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct Failure {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Failure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn from_http(status: u16, body: &str) -> Self {
        #[derive(Deserialize)]
        struct Envelope {
            error: serde_json::Value,
        }
        let parsed =
            serde_json::from_str::<Envelope>(body)
                .ok()
                .and_then(|envelope| match envelope.error {
                    serde_json::Value::String(message) => Some(Failure::new("api", message)),
                    other => serde_json::from_value::<Failure>(other).ok(),
                });
        match parsed {
            Some(mut failure) => {
                if failure.status.is_none() {
                    failure.status = Some(status);
                }
                failure
            }
            None => {
                let message = if body.trim().is_empty() {
                    format!("HTTP {status}")
                } else {
                    body.trim().to_string()
                };
                Failure::new("api", message).with_status(status)
            }
        }
    }
}

/// The first header named `name`, whatever its case.
pub fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub fn encode_bytes(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn decode_bytes(text: &str) -> Result<Vec<u8>, Failure> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|err| Failure::new("conversation", format!("conversation: {err}")))
}

pub fn encode_vv(vv: &loro::VersionVector) -> Option<String> {
    serde_json::to_vec(vv)
        .ok()
        .map(|bytes| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub fn decode_vv(text: &str) -> Option<loro::VersionVector> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn json_stream<T: Serialize + Send + 'static>(
    items: impl Stream<Item = T> + Send + 'static,
) -> BoxStream<'static, String> {
    items
        .filter_map(|item| async move { serde_json::to_string(&item).ok() })
        .boxed()
}

pub(crate) fn heard<T: Clone + Send + 'static>(
    mut receiver: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    async_stream::stream! {
        while let Ok(item) = receiver.recv().await {
            yield item;
        }
    }
}

pub fn media_route(context: &str, path: &str) -> String {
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
