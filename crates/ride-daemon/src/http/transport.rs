//! Where a daemon is, and how a request reaches it.
//!
//! This is the whole of the client's line protocol: a path goes in, an
//! address comes out, and the address never leaves. A request carries the
//! session cookie only when the caller hands a session over, and every
//! signed request declares this process's `connect_id` beside it.

use reqwest::{Client, Method, RequestBuilder};
use serde_json::Value;

use super::ApiError;
use crate::connection::{CONNECT_ID_HEADER, connect_id};
use crate::credential::SESSION_COOKIE;

/// Where a daemon is and how a request reaches it. No identity: it can send
/// bare, and it attaches a session when the caller hands one over.
///
/// This is the only place a URL exists — a path goes in, an address comes
/// out, and the address never leaves.
#[derive(Debug, Clone)]
pub(super) struct Transport {
    base_url: String,
    http: Client,
}

impl Transport {
    pub(super) fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http: Client::new(),
        }
    }

    pub(super) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// An absolute path on the daemon: `url("/api/agents")`.
    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// The same path, spoken in frames both ways.
    pub(super) fn socket_url(&self, path: &str) -> String {
        let url = self.url(path);
        if let Some(rest) = url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            url
        }
    }

    /// What signs a request: the session cookie, and this process's
    /// connection.
    pub(super) fn signed_headers(session: &str) -> [(&'static str, String); 2] {
        [
            ("Cookie", format!("{SESSION_COOKIE}={session}")),
            (CONNECT_ID_HEADER, connect_id().to_string()),
        ]
    }

    /// Send to `path`. Every request the client makes starts here, and
    /// `session` travels in the cookie when there is one — nothing else
    /// decides whether a request is signed.
    pub(super) async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        session: Option<&str>,
    ) -> Result<reqwest::Response, ApiError> {
        let mut req = self.http.request(method, self.url(path));
        if let Some(body) = body {
            let encoded = serde_json::to_vec(body)?;
            req = req.header("content-type", "application/json").body(encoded);
        }
        Ok(signed(req, session).send().await?)
    }

    /// Send one binary body. The bytes are kept so a fresh token can send
    /// them again.
    pub(super) async fn send_bytes(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        session: Option<&str>,
    ) -> Result<reqwest::Response, ApiError> {
        let req = self
            .http
            .request(method, self.url(path))
            .header("content-type", "application/zip")
            .body(body);
        Ok(signed(req, session).send().await?)
    }

    /// Send a live body — a stream that keeps producing. No retry: a body
    /// that cannot be replayed cannot be sent twice.
    pub(super) async fn send_stream(
        &self,
        path: &str,
        body: reqwest::Body,
        session: Option<&str>,
    ) -> Result<reqwest::Response, ApiError> {
        let req = self.http.post(self.url(path)).body(body);
        Ok(signed(req, session).send().await?)
    }
}

/// `req` with the session cookie and this process's `connect_id`, when there
/// is a session.
fn signed(req: RequestBuilder, session: Option<&str>) -> RequestBuilder {
    match session {
        Some(session) => Transport::signed_headers(session)
            .into_iter()
            .fold(req, |req, (name, value)| req.header(name, value)),
        None => req,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_socket_is_the_same_path_in_frames() {
        let plain = Transport::new("http://127.0.0.1:17433");
        assert_eq!(
            plain.socket_url("/api/agents/a1/socket"),
            "ws://127.0.0.1:17433/api/agents/a1/socket"
        );
        let secure = Transport::new("https://sheason.site:30005/");
        assert_eq!(
            secure.socket_url("/api/agents/a1/socket"),
            "wss://sheason.site:30005/api/agents/a1/socket"
        );
    }
}
