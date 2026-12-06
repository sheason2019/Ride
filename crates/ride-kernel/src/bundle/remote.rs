//! Remote code-bundle resolution and artifact fetching (`ride-release.json`
//! and direct zip URLs, with shorthand syntax for GitHub Releases).
//!
//! Users pass one string (`owner/repo`, `owner/repo@v0.2.0#bundle`,
//! `https://github.com/owner/repo`, or `https://.../ride-release.json`), and
//! this module turns it into verified zip bytes plus a [`BundleSource::Remote`]
//! provenance record ready for [`super::ModuleLoader`].

use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

use super::{BundleSource, MAX_BUNDLE_ARTIFACT_BYTES};
use crate::socket::http_client;
use crate::wasm::PROTOCOL_VERSION;

/// Schema format this kernel speaks for `ride-release.json`.
pub const RELEASE_FORMAT: u32 = 1;

/// Default release manifest file hosted alongside bundle zips.
pub const RELEASE_MANIFEST_FILE: &str = "ride-release.json";

const MAX_RELEASE_MANIFEST_BYTES: usize = 1024 * 1024;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
const ARTIFACT_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_GITHUB_BASE: &str = "https://github.com";

fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// A remote artifact downloaded and verified by SHA-256.
#[derive(Debug)]
pub struct FetchedBundle {
    pub zip: Vec<u8>,
    pub source: BundleSource,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseManifest {
    pub format: u32,
    #[serde(default)]
    pub tag: Option<String>,
    pub bundles: Vec<ReleaseBundle>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseBundle {
    pub name: String,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    pub asset: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedSpec {
    GitHub {
        owner: String,
        repo: String,
        tag: Option<String>,
        bundle: Option<String>,
    },
    DirectManifest {
        url: String,
        bundle: Option<String>,
    },
    DirectZip {
        url: String,
        bundle: Option<String>,
    },
}

/// Whether `raw` looks like a remote bundle URL or GitHub shorthand rather
/// than a local filesystem path.
pub fn is_remote_spec(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("github:")
        || trimmed.starts_with("github.com/")
    {
        return true;
    }
    parse_github_shorthand(trimmed).is_ok()
}

/// Fetch and verify a bundle from a remote URL or GitHub spec.
pub async fn fetch(spec: &str) -> Result<FetchedBundle, String> {
    let base = github_base_from_env();
    let token = std::env::var("GITHUB_TOKEN").ok().filter(|v| !v.is_empty());
    fetch_with_base(spec, &base, token.as_deref()).await
}

pub(crate) async fn fetch_with_base(
    spec: &str,
    github_base: &str,
    github_token: Option<&str>,
) -> Result<FetchedBundle, String> {
    let trimmed = spec.trim();
    let base = github_base.trim_end_matches('/');
    match parse_spec(trimmed)? {
        ParsedSpec::GitHub {
            owner,
            repo,
            tag,
            bundle,
        } => {
            fetch_github(
                trimmed,
                base,
                &owner,
                &repo,
                tag.as_deref(),
                bundle.as_deref(),
                github_token,
            )
            .await
        }
        ParsedSpec::DirectManifest { url, bundle } => {
            fetch_manifest(trimmed, &url, bundle.as_deref(), github_token).await
        }
        ParsedSpec::DirectZip { url, bundle } => {
            fetch_direct_or_sniff(trimmed, &url, bundle.as_deref(), github_token).await
        }
    }
}

fn github_base_from_env() -> String {
    std::env::var("RIDE_GITHUB_BASE")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_BASE.to_string())
}

fn parse_spec(raw: &str) -> Result<ParsedSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("bundle spec must not be empty".into());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return parse_http_url(trimmed);
    }
    if let Some(rest) = trimmed
        .strip_prefix("github:")
        .or_else(|| trimmed.strip_prefix("github.com/"))
    {
        return parse_github_shorthand(rest).map_err(|_| bad_spec_error(trimmed));
    }
    parse_github_shorthand(trimmed).map_err(|_| bad_spec_error(trimmed))
}

fn bad_spec_error(spec: &str) -> String {
    format!(
        "`{spec}` is not a valid remote bundle spec: expected `owner/repo`, \
         `owner/repo@tag#bundle`, `https://github.com/owner/repo`, or `https://.../bundle.zip`"
    )
}

fn parse_http_url(raw: &str) -> Result<ParsedSpec, String> {
    let mut parsed = Url::parse(raw).map_err(|err| format!("invalid bundle URL `{raw}`: {err}"))?;
    let bundle = parsed
        .fragment()
        .filter(|frag| !frag.is_empty())
        .map(str::to_string);
    parsed.set_fragment(None);
    let clean_url = parsed.to_string();

    let is_github_host = parsed.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("github.com") || host.eq_ignore_ascii_case("www.github.com")
    });
    if is_github_host {
        let segs: Vec<&str> = parsed
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        match segs.as_slice() {
            [owner, repo] => {
                return Ok(ParsedSpec::GitHub {
                    owner: (*owner).to_string(),
                    repo: repo.trim_end_matches(".git").to_string(),
                    tag: None,
                    bundle,
                });
            }
            [owner, repo, "releases"] | [owner, repo, "releases", "latest"] => {
                return Ok(ParsedSpec::GitHub {
                    owner: (*owner).to_string(),
                    repo: (*repo).to_string(),
                    tag: None,
                    bundle,
                });
            }
            [owner, repo, "releases", "tag", tag] => {
                return Ok(ParsedSpec::GitHub {
                    owner: (*owner).to_string(),
                    repo: (*repo).to_string(),
                    tag: Some((*tag).to_string()),
                    bundle,
                });
            }
            [owner, repo, "releases", "download", _, asset] => {
                let _ = (owner, repo);
                if asset.ends_with(".json") {
                    return Ok(ParsedSpec::DirectManifest {
                        url: clean_url,
                        bundle,
                    });
                }
                return Ok(ParsedSpec::DirectZip {
                    url: clean_url,
                    bundle,
                });
            }
            _ => {}
        }
    }

    if parsed.path().ends_with(".json") {
        Ok(ParsedSpec::DirectManifest {
            url: clean_url,
            bundle,
        })
    } else {
        Ok(ParsedSpec::DirectZip {
            url: clean_url,
            bundle,
        })
    }
}

fn parse_github_shorthand(raw: &str) -> Result<ParsedSpec, ()> {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.starts_with('.')
        || trimmed.starts_with('~')
    {
        return Err(());
    }
    let (without_bundle, bundle) = match trimmed.split_once('#') {
        Some((head, frag)) if !frag.is_empty() => (head, Some(frag.to_string())),
        Some(_) => return Err(()),
        None => (trimmed, None),
    };
    let (repo_part, tag) = match without_bundle.split_once('@') {
        Some((head, ver)) if !ver.is_empty() => (head, Some(ver.to_string())),
        Some(_) => return Err(()),
        None => (without_bundle, None),
    };
    if repo_part.ends_with(".zip") {
        return Err(());
    }
    let Some((owner, repo)) = repo_part.split_once('/') else {
        return Err(());
    };
    let repo = repo.trim_end_matches(".git");
    if !valid_repo_segment(owner) || !valid_repo_segment(repo) {
        return Err(());
    }
    Ok(ParsedSpec::GitHub {
        owner: owner.to_string(),
        repo: repo.to_string(),
        tag,
        bundle,
    })
}

fn valid_repo_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

async fn fetch_github(
    spec: &str,
    base: &str,
    owner: &str,
    repo: &str,
    tag: Option<&str>,
    bundle: Option<&str>,
    token: Option<&str>,
) -> Result<FetchedBundle, String> {
    let manifest_url = github_asset_url(base, owner, repo, tag, RELEASE_MANIFEST_FILE);
    match fetch_bytes(
        &manifest_url,
        MAX_RELEASE_MANIFEST_BYTES,
        MANIFEST_TIMEOUT,
        token,
    )
    .await?
    {
        Some(bytes) => {
            let manifest = parse_release_manifest(&manifest_url, &bytes)?;
            let entry = select_bundle(spec, &manifest.bundles, bundle)?;
            precheck_release_bundle(entry)?;
            let resolved_tag = manifest.tag.as_deref().or(tag);
            let zip_url =
                if entry.asset.starts_with("http://") || entry.asset.starts_with("https://") {
                    entry.asset.clone()
                } else {
                    github_asset_url(base, owner, repo, resolved_tag, &entry.asset)
                };
            download_verified_zip(spec, &zip_url, resolved_tag, entry.sha256.as_deref(), token)
                .await
        }
        None => {
            let fallback_asset = match bundle {
                Some(name) if name.ends_with(".zip") => name.to_string(),
                Some(name) => format!("{name}.zip"),
                None => format!("{repo}.zip"),
            };
            let zip_url = github_asset_url(base, owner, repo, tag, &fallback_asset);
            download_verified_zip(spec, &zip_url, tag, None, token).await
        }
    }
}

fn github_asset_url(base: &str, owner: &str, repo: &str, tag: Option<&str>, asset: &str) -> String {
    let asset = asset.trim_start_matches('/');
    match tag {
        Some(tag) => format!("{base}/{owner}/{repo}/releases/download/{tag}/{asset}"),
        None => format!("{base}/{owner}/{repo}/releases/latest/download/{asset}"),
    }
}

async fn fetch_manifest(
    spec: &str,
    manifest_url: &str,
    bundle: Option<&str>,
    token: Option<&str>,
) -> Result<FetchedBundle, String> {
    let bytes = fetch_bytes(
        manifest_url,
        MAX_RELEASE_MANIFEST_BYTES,
        MANIFEST_TIMEOUT,
        token,
    )
    .await?
    .ok_or_else(|| format!("release manifest not found at {manifest_url}"))?;
    finish_from_manifest(spec, manifest_url, &bytes, bundle, token).await
}

async fn fetch_direct_or_sniff(
    spec: &str,
    url: &str,
    bundle: Option<&str>,
    token: Option<&str>,
) -> Result<FetchedBundle, String> {
    let bytes = fetch_bytes(url, MAX_BUNDLE_ARTIFACT_BYTES, ARTIFACT_TIMEOUT, token)
        .await?
        .ok_or_else(|| format!("remote bundle artifact not found at {url}"))?;
    if bytes.starts_with(b"PK") {
        let sha256 = sha256_hex(&bytes);
        return Ok(FetchedBundle {
            zip: bytes,
            source: BundleSource::Remote {
                spec: spec.to_string(),
                url: url.to_string(),
                tag: None,
                sha256,
            },
        });
    }
    if bytes.trim_ascii_start().starts_with(b"{") {
        return finish_from_manifest(spec, url, &bytes, bundle, token).await;
    }
    Err(format!(
        "remote artifact at {url} is neither a zip nor a {RELEASE_MANIFEST_FILE} manifest"
    ))
}

async fn finish_from_manifest(
    spec: &str,
    manifest_url: &str,
    bytes: &[u8],
    bundle: Option<&str>,
    token: Option<&str>,
) -> Result<FetchedBundle, String> {
    let manifest = parse_release_manifest(manifest_url, bytes)?;
    let entry = select_bundle(spec, &manifest.bundles, bundle)?;
    precheck_release_bundle(entry)?;
    let base = Url::parse(manifest_url)
        .map_err(|err| format!("invalid manifest URL `{manifest_url}`: {err}"))?;
    let zip_url = base
        .join(&entry.asset)
        .map_err(|err| format!("invalid asset URL `{}`: {err}", entry.asset))?
        .to_string();
    download_verified_zip(
        spec,
        &zip_url,
        manifest.tag.as_deref(),
        entry.sha256.as_deref(),
        token,
    )
    .await
}

fn parse_release_manifest(url: &str, bytes: &[u8]) -> Result<ReleaseManifest, String> {
    let manifest: ReleaseManifest = serde_json::from_slice(bytes)
        .map_err(|err| format!("invalid release manifest from {url}: {err}"))?;
    if manifest.format != RELEASE_FORMAT {
        return Err(format!(
            "release manifest at {url} has format {}, expected {RELEASE_FORMAT}",
            manifest.format
        ));
    }
    Ok(manifest)
}

fn select_bundle<'a>(
    spec: &str,
    bundles: &'a [ReleaseBundle],
    wanted: Option<&str>,
) -> Result<&'a ReleaseBundle, String> {
    if bundles.is_empty() {
        return Err(format!("release manifest for `{spec}` lists no bundles"));
    }
    if let Some(wanted) = wanted {
        return bundles.iter().find(|b| b.name == wanted).ok_or_else(|| {
            let names: Vec<&str> = bundles.iter().map(|b| b.name.as_str()).collect();
            format!(
                "bundle `{wanted}` not found in `{spec}`; available bundles: {}",
                names.join(", ")
            )
        });
    }
    if bundles.len() == 1 {
        return Ok(&bundles[0]);
    }
    let names: Vec<&str> = bundles.iter().map(|b| b.name.as_str()).collect();
    Err(format!(
        "release for `{spec}` provides multiple bundles ({}); specify one with `{spec}#<name>`",
        names.join(", ")
    ))
}

fn precheck_release_bundle(entry: &ReleaseBundle) -> Result<(), String> {
    if entry.protocol != PROTOCOL_VERSION {
        return Err(format!(
            "bundle `{}` targets kernel protocol `{}`, expected `{PROTOCOL_VERSION}`",
            entry.name, entry.protocol
        ));
    }
    if let Some(size) = entry.size
        && size > MAX_BUNDLE_ARTIFACT_BYTES as u64
    {
        return Err(format!(
            "bundle `{}` is {size} bytes, exceeding the {MAX_BUNDLE_ARTIFACT_BYTES} byte limit",
            entry.name
        ));
    }
    Ok(())
}

async fn download_verified_zip(
    spec: &str,
    zip_url: &str,
    tag: Option<&str>,
    expected_sha256: Option<&str>,
    token: Option<&str>,
) -> Result<FetchedBundle, String> {
    let bytes = fetch_bytes(zip_url, MAX_BUNDLE_ARTIFACT_BYTES, ARTIFACT_TIMEOUT, token)
        .await?
        .ok_or_else(|| format!("bundle archive not found at {zip_url}"))?;
    if !bytes.starts_with(b"PK") {
        return Err(format!(
            "remote bundle at {zip_url} is not a zip archive (expected `PK` header)"
        ));
    }
    let actual_sha256 = sha256_hex(&bytes);
    if let Some(expected) = expected_sha256 {
        let expected = expected.trim();
        if !expected.eq_ignore_ascii_case(&actual_sha256) {
            return Err(format!(
                "sha256 mismatch for {zip_url}: expected {expected}, got {actual_sha256}"
            ));
        }
    }
    Ok(FetchedBundle {
        zip: bytes,
        source: BundleSource::Remote {
            spec: spec.to_string(),
            url: zip_url.to_string(),
            tag: tag.map(str::to_string),
            sha256: actual_sha256,
        },
    })
}

async fn fetch_bytes(
    url: &str,
    max_bytes: usize,
    timeout: Duration,
    token: Option<&str>,
) -> Result<Option<Vec<u8>>, String> {
    let mut req = http_client().get(url).timeout(timeout).header(
        http::header::USER_AGENT,
        concat!("ride-kernel/", env!("CARGO_PKG_VERSION")),
    );
    if let Some(token) = token
        && is_github_api_or_web_host(url)
    {
        req = req.bearer_auth(token);
    }
    let mut resp = req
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

fn is_github_api_or_web_host(url: &str) -> bool {
    Url::parse(url).ok().is_some_and(|parsed| {
        parsed.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("github.com") || host.eq_ignore_ascii_case("api.github.com")
        })
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::get;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct MockAssets {
        routes: Arc<HashMap<String, (StatusCode, Vec<u8>)>>,
        hits: Arc<HashMap<String, Arc<AtomicUsize>>>,
    }

    impl MockAssets {
        fn with(entries: Vec<(&str, StatusCode, Vec<u8>)>) -> Self {
            let mut routes = HashMap::new();
            let mut hits = HashMap::new();
            for (path, status, body) in entries {
                routes.insert(path.to_string(), (status, body));
                hits.insert(path.to_string(), Arc::new(AtomicUsize::new(0)));
            }
            Self {
                routes: Arc::new(routes),
                hits: Arc::new(hits),
            }
        }

        fn hit_count(&self, path: &str) -> usize {
            self.hits
                .get(path)
                .map_or(0, |counter| counter.load(Ordering::SeqCst))
        }
    }

    async fn serve_mock(
        State(state): State<MockAssets>,
        uri: axum::http::Uri,
    ) -> (StatusCode, Bytes) {
        let path = uri.path();
        if let Some(counter) = state.hits.get(path) {
            counter.fetch_add(1, Ordering::SeqCst);
        }
        match state.routes.get(path) {
            Some((status, body)) => (*status, Bytes::from(body.clone())),
            None => (StatusCode::NOT_FOUND, Bytes::from_static(b"not found")),
        }
    }

    async fn start_mock(state: MockAssets) -> String {
        let app = Router::new().fallback(get(serve_mock)).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local server");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[test]
    fn remote_spec_detection_handles_shorthand_urls_and_local_paths() {
        assert!(is_remote_spec("owner/repo"));
        assert!(is_remote_spec("owner/repo@v0.2.0"));
        assert!(is_remote_spec("owner/repo@v0.2.0#ride-std"));
        assert!(is_remote_spec("github:owner/repo"));
        assert!(is_remote_spec("github.com/owner/repo"));
        assert!(is_remote_spec("https://github.com/owner/repo"));
        assert!(is_remote_spec("https://example.com/ride-release.json"));

        assert!(!is_remote_spec(""));
        assert!(!is_remote_spec("./bundle.zip"));
        assert!(!is_remote_spec("/tmp/bundle.zip"));
        assert!(!is_remote_spec("dist/ride-std.zip"));
        assert!(!is_remote_spec("C:\\bundles\\ride-std.zip"));
        assert!(!is_remote_spec("../other/bundle.zip"));
    }

    #[test]
    fn spec_parser_covers_github_and_direct_urls() {
        assert_eq!(
            parse_spec("owner/repo@v0.2.0#ride-std").unwrap(),
            ParsedSpec::GitHub {
                owner: "owner".into(),
                repo: "repo".into(),
                tag: Some("v0.2.0".into()),
                bundle: Some("ride-std".into()),
            }
        );
        assert_eq!(
            parse_spec("https://github.com/owner/repo.git#core").unwrap(),
            ParsedSpec::GitHub {
                owner: "owner".into(),
                repo: "repo".into(),
                tag: None,
                bundle: Some("core".into()),
            }
        );
        assert_eq!(
            parse_spec("https://github.com/owner/repo/releases/tag/v1.0.0").unwrap(),
            ParsedSpec::GitHub {
                owner: "owner".into(),
                repo: "repo".into(),
                tag: Some("v1.0.0".into()),
                bundle: None,
            }
        );
        assert_eq!(
            parse_spec("https://cdn.example.com/bundles/ride-release.json#std").unwrap(),
            ParsedSpec::DirectManifest {
                url: "https://cdn.example.com/bundles/ride-release.json".into(),
                bundle: Some("std".into()),
            }
        );
        assert_eq!(
            parse_spec("https://cdn.example.com/bundles/ride-std.zip").unwrap(),
            ParsedSpec::DirectZip {
                url: "https://cdn.example.com/bundles/ride-std.zip".into(),
                bundle: None,
            }
        );
    }

    #[tokio::test]
    async fn github_manifest_fetches_verifies_sha256_and_records_source() {
        let zip = b"PK\x03\x04dummy-zip-content".to_vec();
        let digest = sha256_hex(&zip);
        let manifest = serde_json::json!({
            "format": 1,
            "tag": "v0.2.0",
            "bundles": [{
                "name": "ride-std",
                "version": "0.2.0",
                "protocol": PROTOCOL_VERSION,
                "asset": "ride-std-0.2.0.zip",
                "sha256": digest,
                "size": zip.len(),
            }]
        })
        .to_string()
        .into_bytes();

        let mock = MockAssets::with(vec![
            (
                "/acme/bundles/releases/latest/download/ride-release.json",
                StatusCode::OK,
                manifest,
            ),
            (
                "/acme/bundles/releases/download/v0.2.0/ride-std-0.2.0.zip",
                StatusCode::OK,
                zip.clone(),
            ),
        ]);
        let base = start_mock(mock).await;
        let fetched = fetch_with_base("acme/bundles", &base, None)
            .await
            .expect("fetch succeeds");
        assert_eq!(fetched.zip, zip);
        assert_eq!(
            fetched.source,
            BundleSource::Remote {
                spec: "acme/bundles".into(),
                url: format!("{base}/acme/bundles/releases/download/v0.2.0/ride-std-0.2.0.zip"),
                tag: Some("v0.2.0".into()),
                sha256: digest,
            }
        );
    }

    #[tokio::test]
    async fn sha256_mismatch_is_rejected() {
        let zip = b"PK\x03\x04bad".to_vec();
        let manifest = serde_json::json!({
            "format": 1,
            "bundles": [{
                "name": "demo",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asset": "demo.zip",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
            }]
        })
        .to_string()
        .into_bytes();
        let mock = MockAssets::with(vec![
            ("/ride-release.json", StatusCode::OK, manifest),
            ("/demo.zip", StatusCode::OK, zip),
        ]);
        let base = start_mock(mock).await;
        let err = fetch_with_base(
            &format!("{base}/ride-release.json"),
            DEFAULT_GITHUB_BASE,
            None,
        )
        .await
        .expect_err("sha mismatch fails");
        assert!(err.contains("sha256 mismatch"), "{err}");
    }

    #[tokio::test]
    async fn incompatible_protocol_fails_before_downloading_zip() {
        let manifest = serde_json::json!({
            "format": 1,
            "bundles": [{
                "name": "future",
                "version": "9.0.0",
                "protocol": "99.0.0",
                "asset": "future.zip",
            }]
        })
        .to_string()
        .into_bytes();
        let mock = MockAssets::with(vec![
            ("/ride-release.json", StatusCode::OK, manifest),
            ("/future.zip", StatusCode::OK, b"PK\x03\x04".to_vec()),
        ]);
        let base = start_mock(mock.clone()).await;
        let err = fetch_with_base(
            &format!("{base}/ride-release.json"),
            DEFAULT_GITHUB_BASE,
            None,
        )
        .await
        .expect_err("incompatible protocol fails");
        assert!(err.contains("99.0.0"), "{err}");
        assert_eq!(mock.hit_count("/future.zip"), 0, "zip must not be fetched");
    }

    #[tokio::test]
    async fn multi_bundle_manifest_requires_or_selects_fragment() {
        let zip_a = b"PK\x03\x04alpha".to_vec();
        let zip_b = b"PK\x03\x04beta".to_vec();
        let manifest = serde_json::json!({
            "format": 1,
            "bundles": [
                { "name": "alpha", "version": "0.1.0", "asset": "alpha.zip" },
                { "name": "beta", "version": "0.2.0", "asset": "beta.zip" },
            ]
        })
        .to_string()
        .into_bytes();
        let mock = MockAssets::with(vec![
            ("/ride-release.json", StatusCode::OK, manifest),
            ("/alpha.zip", StatusCode::OK, zip_a),
            ("/beta.zip", StatusCode::OK, zip_b.clone()),
        ]);
        let base = start_mock(mock).await;
        let err = fetch_with_base(
            &format!("{base}/ride-release.json"),
            DEFAULT_GITHUB_BASE,
            None,
        )
        .await
        .expect_err("ambiguous bundle fails");
        assert!(err.contains("alpha") && err.contains("beta"), "{err}");

        let picked = fetch_with_base(
            &format!("{base}/ride-release.json#beta"),
            DEFAULT_GITHUB_BASE,
            None,
        )
        .await
        .expect("fragment selects beta");
        assert_eq!(picked.zip, zip_b);
    }

    #[tokio::test]
    async fn direct_zip_and_extensionless_manifest_sniff_correctly() {
        let zip = b"PK\x03\x04direct".to_vec();
        let manifest = serde_json::json!({
            "format": 1,
            "bundles": [{ "name": "sniffed", "version": "0.1.0", "asset": "/raw.zip" }]
        })
        .to_string()
        .into_bytes();
        let mock = MockAssets::with(vec![
            ("/latest", StatusCode::OK, manifest),
            ("/raw.zip", StatusCode::OK, zip.clone()),
        ]);
        let base = start_mock(mock).await;
        let direct = fetch_with_base(&format!("{base}/raw.zip"), DEFAULT_GITHUB_BASE, None)
            .await
            .expect("direct zip works");
        assert_eq!(direct.zip, zip);

        let sniffed = fetch_with_base(&format!("{base}/latest"), DEFAULT_GITHUB_BASE, None)
            .await
            .expect("extensionless manifest sniffs");
        assert_eq!(sniffed.zip, zip);
    }

    #[tokio::test]
    async fn github_falls_back_to_repo_zip_when_release_manifest_missing() {
        let zip = b"PK\x03\x04fallback".to_vec();
        let mock = MockAssets::with(vec![(
            "/acme/my-bundle/releases/latest/download/my-bundle.zip",
            StatusCode::OK,
            zip.clone(),
        )]);
        let base = start_mock(mock).await;
        let fetched = fetch_with_base("acme/my-bundle", &base, None)
            .await
            .expect("fallback zip works");
        assert_eq!(fetched.zip, zip);
    }
}
