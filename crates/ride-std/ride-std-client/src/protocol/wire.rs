//! Wire shapes, sync frames, version vector encoding and media path helpers
//! spoken between this client module and the daemon.

use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
pub const RPC_CHANNEL: &str = "rpc";
pub const LINK_GONE_FAILURE: &str = "link_gone";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
}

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

    #[cfg(test)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncFrame {
    Update {
        update: String,
    },
    UpdateStart {
        id: String,
        total: usize,
    },
    UpdateChunk {
        id: String,
        offset: usize,
        update: String,
    },
    UpdateEnd {
        id: String,
    },
    UpdateAck {
        id: String,
        offset: usize,
    },
    Ready {
        vv: String,
    },
    Error {
        failure: Failure,
    },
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

pub fn media_route(context: &str, path: &str) -> String {
    let encoded_path = path
        .split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/");
    format!("/api/media/{}/{encoded_path}", encode_segment(context))
}

fn encode_segment(segment: &str) -> String {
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

pub fn content_path(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let ext = match media_type(bytes) {
        Some("image/png") => "png",
        Some("image/jpeg") => "jpg",
        Some("image/webp") => "webp",
        Some("image/gif") => "gif",
        Some("video/mp4") => "mp4",
        Some("video/quicktime") => "mov",
        Some("video/webm") => "webm",
        Some("video/x-matroska") => "mkv",
        _ => "bin",
    };
    format!("images/{hex}.{ext}")
}

pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        Some(if &bytes[8..12] == b"qt  " {
            "video/quicktime"
        } else {
            "video/mp4"
        })
    } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        Some(if bytes.windows(4).any(|w| w == b"webm") {
            "video/webm"
        } else {
            "video/x-matroska"
        })
    } else {
        None
    }
}

pub fn is_safe_relative(relative: &str) -> bool {
    let clean = relative.trim().replace('\\', "/");
    !clean.is_empty()
        && !clean.starts_with('/')
        && !clean.contains('\0')
        && clean
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains(':'))
}
