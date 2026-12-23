//! Wire shapes, sync frames, version vector encoding and media path helpers
//! spoken between this client module and the daemon.

pub use crate::ride::std_agent::events::Failure;
use base64::Engine;
use sha2::{Digest, Sha256};

impl Eq for Failure {}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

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

    pub fn other(message: impl Into<String>) -> Self {
        Self::new("other", message)
    }

    pub fn from_bus_error(err: String) -> Self {
        if let Some(msg) = err.strip_prefix("unauthorized: ") {
            return Self::new("unauthorized", msg).with_status(401);
        }
        if let Some(rest) = err.strip_prefix("http ")
            && let Some((code_str, msg)) = rest.split_once(": ")
            && let Ok(status) = code_str.parse::<u16>()
        {
            let code = if status == 401 || status == 403 {
                "unauthorized"
            } else {
                "api"
            };
            return Self::new(code, msg).with_status(status);
        }
        Self::other(err)
    }

    #[cfg(test)]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl From<serde_json::Error> for Failure {
    fn from(err: serde_json::Error) -> Self {
        use std::error::Error as _;
        let mut text = err.to_string();
        let mut source = err.source();
        while let Some(cause) = source {
            let part = cause.to_string();
            if !part.is_empty() && !text.contains(&part) {
                text.push_str(": ");
                text.push_str(&part);
            }
            source = cause.source();
        }
        Self::new("json", text)
    }
}

pub fn decode_bytes(text: &str) -> Result<Vec<u8>, Failure> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|err| Failure::new("conversation", format!("conversation: {err}")))
}

fn infer_media(bytes: &[u8]) -> Option<infer::Type> {
    infer::get(bytes).filter(|t| {
        matches!(
            t.matcher_type(),
            infer::MatcherType::Image | infer::MatcherType::Video
        )
    })
}

pub fn content_path(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let ext = infer_media(bytes).map_or("bin", |t| t.extension());
    format!("images/{hex}.{ext}")
}

pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    infer_media(bytes).map(|t| t.mime_type())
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
