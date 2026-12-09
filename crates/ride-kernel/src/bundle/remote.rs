//! Direct HTTPS/HTTP `.zip` bundle artifact fetching.
//!
//! All `owner/repo` shorthand and GHCR/registry specs resolve through [`super::oci`].
//! This module handles explicit `http://` / `https://` direct `.zip` URLs.

use std::time::Duration;

use url::Url;

use super::{BundleSource, MAX_BUNDLE_ARTIFACT_BYTES, sha256_hex};
use crate::socket::http_client;

const ARTIFACT_TIMEOUT: Duration = Duration::from_secs(120);

/// A remote zip artifact downloaded and verified by SHA-256.
#[derive(Debug)]
pub struct FetchedBundle {
    pub zip: Vec<u8>,
    pub source: BundleSource,
}

/// Whether `raw` is a direct `http://` / `https://` bundle URL.
pub fn is_remote_spec(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("http://") || trimmed.starts_with("https://")
}

/// Fetch and verify a direct `http://` or `https://` `.zip` bundle URL.
pub async fn fetch(spec: &str) -> Result<FetchedBundle, String> {
    let trimmed = spec.trim();
    let parsed =
        Url::parse(trimmed).map_err(|err| format!("invalid bundle URL `{trimmed}`: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "`{trimmed}` is not a valid direct bundle URL (expected `http://` or `https://`)"
        ));
    }
    let bytes = fetch_bytes(trimmed, MAX_BUNDLE_ARTIFACT_BYTES, ARTIFACT_TIMEOUT)
        .await?
        .ok_or_else(|| format!("remote bundle artifact not found at {trimmed}"))?;
    if !bytes.starts_with(b"PK") {
        return Err(format!(
            "remote bundle at {trimmed} is not a zip archive (expected `PK` header)"
        ));
    }
    let sha256 = sha256_hex(&bytes);
    Ok(FetchedBundle {
        zip: bytes,
        source: BundleSource::Remote {
            spec: trimmed.to_string(),
            url: trimmed.to_string(),
            tag: None,
            sha256,
        },
    })
}

async fn fetch_bytes(
    url: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, String> {
    let mut resp = http_client()
        .get(url)
        .timeout(timeout)
        .header(
            http::header::USER_AGENT,
            concat!("ride-kernel/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|err| format!("fetching {url} failed: {err}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(format!("fetching {url} returned HTTP {status}"));
    }
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "response from {url} is {len} bytes, exceeding limit of {max_bytes} bytes"
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| format!("reading body from {url} failed: {err}"))?
    {
        let next = buf
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| format!("response from {url} exceeded size limit"))?;
        if next > max_bytes {
            return Err(format!(
                "response from {url} exceeded limit of {max_bytes} bytes"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Some(buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::routing::get;

    #[test]
    fn remote_spec_detection_only_matches_http_urls() {
        assert!(is_remote_spec("https://example.com/bundle.zip"));
        assert!(is_remote_spec("http://127.0.0.1:8080/bundle.zip"));
        assert!(!is_remote_spec("owner/repo"));
        assert!(!is_remote_spec("./bundle.zip"));
        assert!(!is_remote_spec("oci://ghcr.io/owner/repo"));
    }

    #[tokio::test]
    async fn fetches_direct_zip_and_rejects_non_zip() {
        let zip_bytes = b"PK\x03\x04fake-zip".to_vec();
        let expected = zip_bytes.clone();
        let app = Router::new()
            .route(
                "/ok.zip",
                get(move || {
                    let b = zip_bytes.clone();
                    async move { (StatusCode::OK, Bytes::from(b)) }
                }),
            )
            .route(
                "/bad.bin",
                get(|| async { (StatusCode::OK, Bytes::from_static(b"not-a-zip")) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let fetched = fetch(&format!("http://{addr}/ok.zip")).await.unwrap();
        assert_eq!(fetched.zip, expected);

        let err = fetch(&format!("http://{addr}/bad.bin")).await.unwrap_err();
        assert!(err.contains("not a zip archive"), "{err}");
    }
}
