use serde::Deserialize;

use crate::error::Failure;

use super::{parse_semver, validate_https_download_url, validate_sha256_hex};

const RELEASES_PER_PAGE: usize = 100;
const SHA256SUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

/// Pure SemVer channel classification derived solely from the version string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemverChannel {
    /// No prerelease segment (e.g. `0.1.2`).
    Stable,
    /// Non-PR, non-debug prerelease (e.g. `0.1.2-rc.3`, `0.1.2-beta.1`).
    Beta,
    /// Per-PR prerelease channel (e.g. `0.1.2-pr.23.42`).
    Pr(u64),
    /// Local debug build (e.g. `0.1.2-debug`).
    Debug,
}

/// Filter rule applied to GitHub Releases for a given build flavor & channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseFilter {
    Stable,
    Beta,
    Pr(u64),
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Clone)]
pub struct SelectedRelease {
    pub version: semver::Version,
    pub release: GitHubRelease,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAssetPair {
    pub asset_url: String,
    pub sig_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidAssetCandidate {
    pub asset_name: String,
    pub apk_url: String,
    pub inline_sha256: Option<String>,
    pub checksums_url: Option<String>,
}

pub fn classify_semver_channel(ver: &semver::Version) -> SemverChannel {
    if ver.pre.is_empty() {
        return SemverChannel::Stable;
    }
    let mut parts = ver.pre.as_str().split('.');
    let first = parts.next().unwrap_or_default();
    if first.eq_ignore_ascii_case("pr")
        && let Some(pr_num) = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
    {
        return SemverChannel::Pr(pr_num);
    }
    if first.eq_ignore_ascii_case("debug") {
        return SemverChannel::Debug;
    }
    SemverChannel::Beta
}

pub fn pr_number_from_version(version: &str) -> Option<u64> {
    let ver = parse_semver(version).ok()?;
    match classify_semver_channel(&ver) {
        SemverChannel::Pr(n) => Some(n),
        _ => None,
    }
}

fn normalize_repo_url(raw: &str) -> &str {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed.strip_suffix(".git").unwrap_or(trimmed)
}

pub(super) fn repo_base_url() -> &'static str {
    normalize_repo_url(ride_kernel::REPO_URL)
}

pub(super) fn release_page_url() -> String {
    format!("{}/releases", repo_base_url())
}

pub(super) fn release_page_url_for_release(release: &GitHubRelease, version: &str) -> String {
    if let Some(url) = release
        .html_url
        .as_deref()
        .map(str::trim)
        .filter(|u| u.starts_with("https://"))
    {
        return url.to_string();
    }
    format!(
        "{}/releases/tag/v{}",
        repo_base_url(),
        version.strip_prefix('v').unwrap_or(version)
    )
}

pub(super) fn github_releases_api_url(repo_url: &str) -> Result<String, Failure> {
    let normalized = normalize_repo_url(repo_url);
    let parsed = url::Url::parse(normalized).map_err(|err| {
        Failure::internal(format!("invalid repository URL `{normalized}`: {err}"))
    })?;
    let mut segments = parsed
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty());
    let (Some(owner), Some(repo)) = (segments.next(), segments.next()) else {
        return Err(Failure::internal(format!(
            "repository URL `{normalized}` is missing owner/repo"
        )));
    };
    if parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
    {
        Ok(format!(
            "https://api.github.com/repos/{owner}/{repo}/releases?per_page={RELEASES_PER_PAGE}"
        ))
    } else {
        Ok(format!(
            "{}://{}/api/v3/repos/{owner}/{repo}/releases?per_page={RELEASES_PER_PAGE}",
            parsed.scheme(),
            parsed.authority()
        ))
    }
}

fn net_err(message: impl Into<String>, url: &str) -> Failure {
    Failure {
        code: "update_network".into(),
        message: message.into(),
        detail: Some(url.to_string()),
    }
}

pub(super) async fn fetch_releases_from(
    client: &reqwest::Client,
    api_url: &str,
) -> Result<Vec<GitHubRelease>, Failure> {
    let resp = client
        .get(api_url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|err| net_err(format!("failed to fetch releases list: {err}"), api_url))?;
    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        let remaining = resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok());
        if remaining == Some("0") || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(net_err(
                "GitHub API rate limit exceeded while checking for updates",
                api_url,
            ));
        }
    }
    if !status.is_success() {
        return Err(net_err(
            format!("GitHub Releases API returned HTTP {}", status.as_u16()),
            api_url,
        ));
    }
    resp.json::<Vec<GitHubRelease>>().await.map_err(|err| {
        net_err(
            format!("failed to parse GitHub Releases API response: {err}"),
            api_url,
        )
    })
}

pub(super) async fn fetch_releases(
    client: &reqwest::Client,
) -> Result<(String, Vec<GitHubRelease>), Failure> {
    let api_url = github_releases_api_url(repo_base_url())?;
    let releases = fetch_releases_from(client, &api_url).await?;
    Ok((api_url, releases))
}

pub fn select_candidate_release(
    releases: &[GitHubRelease],
    current_version: &str,
    filter: ReleaseFilter,
) -> Result<Option<SelectedRelease>, Failure> {
    let current = parse_semver(current_version)?;
    let mut best: Option<SelectedRelease> = None;

    for release in releases {
        if release.draft {
            continue;
        }
        let Ok(ver) = parse_semver(&release.tag_name) else {
            continue;
        };
        if !ver.build.is_empty() {
            continue;
        }
        let channel = classify_semver_channel(&ver);
        let matches = match filter {
            ReleaseFilter::Stable => !release.prerelease && channel == SemverChannel::Stable,
            ReleaseFilter::Beta => matches!(channel, SemverChannel::Stable | SemverChannel::Beta),
            ReleaseFilter::Pr(pr_num) => channel == SemverChannel::Pr(pr_num),
        };
        if !matches || ver <= current {
            continue;
        }
        let replace = match &best {
            None => true,
            Some(prev) => ver > prev.version,
        };
        if replace {
            best = Some(SelectedRelease {
                version: ver,
                release: release.clone(),
            });
        }
    }

    Ok(best)
}

#[cfg(any(desktop, test))]
pub(super) fn current_desktop_target_key() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("darwin-aarch64"),
        ("macos", "x86_64") => Some("darwin-x86_64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("windows", "aarch64") => Some("windows-aarch64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        _ => None,
    }
}

fn find_sig_asset<'a>(
    assets: &'a [GitHubReleaseAsset],
    asset_name: &str,
) -> Option<&'a GitHubReleaseAsset> {
    let expected = format!("{asset_name}.sig");
    assets.iter().find(|a| a.name == expected)
}

fn desktop_suffix_groups(target: &str) -> &'static [&'static [&'static str]] {
    match target {
        "darwin-aarch64" => &[
            &["_aarch64.app.tar.gz", "_arm64.app.tar.gz"],
            &["_universal.app.tar.gz"],
        ],
        "darwin-x86_64" => &[
            &["_x64.app.tar.gz", "_x86_64.app.tar.gz"],
            &["_universal.app.tar.gz"],
        ],
        "windows-x86_64" => &[
            &["_x64-setup.exe", "_x86_64-setup.exe"],
            &["_x64_en-US.msi", "_x64.msi"],
        ],
        "windows-aarch64" => &[&["_arm64-setup.exe"], &["_arm64_en-US.msi", "_arm64.msi"]],
        "linux-x86_64" => &[
            &["_amd64.AppImage.tar.gz", "_x86_64.AppImage.tar.gz"],
            &["_amd64.AppImage", "_x86_64.AppImage"],
        ],
        "linux-aarch64" => &[
            &["_aarch64.AppImage.tar.gz", "_arm64.AppImage.tar.gz"],
            &["_aarch64.AppImage", "_arm64.AppImage"],
        ],
        _ => &[],
    }
}

pub fn find_desktop_assets(
    assets: &[GitHubReleaseAsset],
    target: &str,
) -> Result<Option<DesktopAssetPair>, Failure> {
    for group in desktop_suffix_groups(target) {
        for asset in assets {
            let lower = asset.name.to_ascii_lowercase();
            let suffix_matches = group
                .iter()
                .any(|suffix| lower.ends_with(&suffix.to_ascii_lowercase()));
            if !suffix_matches {
                continue;
            }
            let Some(sig) = find_sig_asset(assets, &asset.name) else {
                continue;
            };
            let asset_url = validate_https_download_url(&asset.browser_download_url)?;
            let sig_url = validate_https_download_url(&sig.browser_download_url)?;
            return Ok(Some(DesktopAssetPair {
                asset_url: asset_url.to_string(),
                sig_url: sig_url.to_string(),
            }));
        }
    }
    Ok(None)
}

pub fn parse_asset_sha256_digest(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    let hex = trimmed.strip_prefix("sha256:").unwrap_or(trimmed);
    validate_sha256_hex(hex).ok()
}

pub fn parse_sha256sums_for_file(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        let entry_name = name_raw.trim().trim_start_matches('*');
        if entry_name == filename {
            return validate_sha256_hex(hash_raw).ok();
        }
    }
    None
}

pub fn find_android_asset(
    assets: &[GitHubReleaseAsset],
) -> Result<Option<AndroidAssetCandidate>, Failure> {
    let preferred = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with("-android-arm64.apk") && !lower.ends_with("-debugsigned.apk")
    });
    let fallback = assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".apk"));
    let Some(apk) = preferred.or(fallback) else {
        return Ok(None);
    };
    let apk_url = validate_https_download_url(&apk.browser_download_url)?;
    let inline_sha256 = parse_asset_sha256_digest(apk.digest.as_deref());
    let checksums_url = match assets.iter().find(|a| a.name == SHA256SUMS_ASSET_NAME) {
        Some(sums) => Some(validate_https_download_url(&sums.browser_download_url)?.to_string()),
        None => None,
    };
    Ok(Some(AndroidAssetCandidate {
        asset_name: apk.name.clone(),
        apk_url: apk_url.to_string(),
        inline_sha256,
        checksums_url,
    }))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn mk_asset(name: &str, url: &str, digest: Option<&str>) -> GitHubReleaseAsset {
        GitHubReleaseAsset {
            name: name.to_string(),
            browser_download_url: url.to_string(),
            digest: digest.map(str::to_string),
        }
    }

    fn mk_release(tag: &str, prerelease: bool, draft: bool) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_string(),
            draft,
            prerelease,
            body: Some(format!("Notes for {tag}")),
            published_at: Some("2027-01-02T06:00:00Z".to_string()),
            html_url: Some(format!(
                "https://github.com/sheason2019/Ride/releases/tag/{tag}"
            )),
            assets: Vec::new(),
        }
    }

    #[test]
    fn classifies_semver_channels_accurately() {
        assert_eq!(
            classify_semver_channel(&parse_semver("0.1.2").unwrap()),
            SemverChannel::Stable
        );
        assert_eq!(
            classify_semver_channel(&parse_semver("0.1.2-rc.3").unwrap()),
            SemverChannel::Beta
        );
        assert_eq!(
            classify_semver_channel(&parse_semver("0.1.2-pr.23.42").unwrap()),
            SemverChannel::Pr(23)
        );
        assert_eq!(
            classify_semver_channel(&parse_semver("0.1.2-debug").unwrap()),
            SemverChannel::Debug
        );
        assert_eq!(pr_number_from_version("0.1.2-pr.23.42"), Some(23));
        assert_eq!(pr_number_from_version("0.1.2-rc.3"), None);
    }

    #[test]
    fn filters_releases_by_semver_channel_with_strict_pr_isolation() {
        let releases = vec![
            mk_release("v0.1.3-pr.26.99", true, false),
            mk_release("v0.1.2-pr.23.45", true, false),
            mk_release("v0.1.2-pr.23.42", true, false),
            mk_release("v0.1.3-rc.1", true, false),
            mk_release("v0.1.2", false, false),
            mk_release("v0.2.0", false, true), // draft ignored
            mk_release("ride-std-v0.9.0", false, false), // non-app tag ignored
        ];

        // Prod stable only sees stable non-draft v0.1.2.
        let stable = select_candidate_release(&releases, "0.1.1", ReleaseFilter::Stable)
            .unwrap()
            .unwrap();
        assert_eq!(stable.version.to_string(), "0.1.2");

        // Prod beta sees v0.1.3-rc.1 and never leaks PR #26 or PR #23.
        let beta = select_candidate_release(&releases, "0.1.2-rc.3", ReleaseFilter::Beta)
            .unwrap()
            .unwrap();
        assert_eq!(beta.version.to_string(), "0.1.3-rc.1");

        // PR #23 only sees newer builds of PR #23, never PR #26 or prod releases.
        let pr23 = select_candidate_release(&releases, "0.1.2-pr.23.42", ReleaseFilter::Pr(23))
            .unwrap()
            .unwrap();
        assert_eq!(pr23.version.to_string(), "0.1.2-pr.23.45");

        // PR #23 at latest build stays up to date despite higher PR #26 & v0.1.3-rc.1.
        assert!(
            select_candidate_release(&releases, "0.1.2-pr.23.45", ReleaseFilter::Pr(23))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn matches_desktop_and_android_release_assets_and_checksums() {
        let valid_hash = "a".repeat(64);
        let assets = vec![
            mk_asset(
                "Ride-Dev_0.1.2-pr.23.45_aarch64.app.tar.gz",
                "https://github.com/o/r/releases/download/v0.1.2-pr.23.45/Ride-Dev_0.1.2-pr.23.45_aarch64.app.tar.gz",
                None,
            ),
            mk_asset(
                "Ride-Dev_0.1.2-pr.23.45_aarch64.app.tar.gz.sig",
                "https://github.com/o/r/releases/download/v0.1.2-pr.23.45/Ride-Dev_0.1.2-pr.23.45_aarch64.app.tar.gz.sig",
                None,
            ),
            mk_asset(
                "Ride-Dev_0.1.2-pr.23.45_x64-setup.exe",
                "https://github.com/o/r/releases/download/v0.1.2-pr.23.45/Ride-Dev_0.1.2-pr.23.45_x64-setup.exe",
                None,
            ),
            mk_asset(
                "Ride-Dev_0.1.2-pr.23.45_x64-setup.exe.sig",
                "https://github.com/o/r/releases/download/v0.1.2-pr.23.45/Ride-Dev_0.1.2-pr.23.45_x64-setup.exe.sig",
                None,
            ),
            mk_asset(
                "Ride-Dev-v0.1.2-pr.23.45-android-arm64.apk",
                "https://github.com/o/r/releases/download/v0.1.2-pr.23.45/Ride-Dev-v0.1.2-pr.23.45-android-arm64.apk",
                Some(&format!("sha256:{valid_hash}")),
            ),
            mk_asset(
                "SHA256SUMS.txt",
                "https://github.com/o/r/releases/download/v0.1.2-pr.23.45/SHA256SUMS.txt",
                None,
            ),
        ];

        let mac = find_desktop_assets(&assets, "darwin-aarch64")
            .unwrap()
            .unwrap();
        assert!(mac.asset_url.ends_with("_aarch64.app.tar.gz"));
        assert!(mac.sig_url.ends_with("_aarch64.app.tar.gz.sig"));

        let win = find_desktop_assets(&assets, "windows-x86_64")
            .unwrap()
            .unwrap();
        assert!(win.asset_url.ends_with("_x64-setup.exe"));

        let android = find_android_asset(&assets).unwrap().unwrap();
        assert_eq!(android.inline_sha256.as_deref(), Some(valid_hash.as_str()));

        let sums = format!(
            "{valid_hash}  Ride-Dev-v0.1.2-pr.23.45-android-arm64.apk\n{}  other.bin\n",
            "b".repeat(64)
        );
        assert_eq!(
            parse_sha256sums_for_file(&sums, "Ride-Dev-v0.1.2-pr.23.45-android-arm64.apk")
                .as_deref(),
            Some(valid_hash.as_str())
        );
    }

    #[test]
    fn skips_unsigned_desktop_asset_within_same_suffix_group() {
        let assets = vec![
            mk_asset(
                "Ride_0.1.2_unsigned_x64-setup.exe",
                "https://github.com/o/r/releases/download/v0.1.2/Ride_0.1.2_unsigned_x64-setup.exe",
                None,
            ),
            mk_asset(
                "Ride_0.1.2_x64-setup.exe",
                "https://github.com/o/r/releases/download/v0.1.2/Ride_0.1.2_x64-setup.exe",
                None,
            ),
            mk_asset(
                "Ride_0.1.2_x64-setup.exe.sig",
                "https://github.com/o/r/releases/download/v0.1.2/Ride_0.1.2_x64-setup.exe.sig",
                None,
            ),
        ];

        let pair = find_desktop_assets(&assets, "windows-x86_64")
            .unwrap()
            .expect("should skip unsigned asset and pick signed pair in same group");
        assert!(pair.asset_url.ends_with("/Ride_0.1.2_x64-setup.exe"));
        assert!(pair.sig_url.ends_with("/Ride_0.1.2_x64-setup.exe.sig"));
    }

    #[test]
    fn builds_github_api_url_from_repo_url() {
        assert_eq!(
            github_releases_api_url("https://github.com/sheason2019/Ride.git/").unwrap(),
            "https://api.github.com/repos/sheason2019/Ride/releases?per_page=100"
        );
    }

    #[tokio::test]
    async fn fetches_releases_json_and_handles_rate_limit_errors() {
        ride_kernel::ensure_rustls_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, extra_hdr, body) = match path {
                        "/ok" => (
                            "200 OK",
                            "",
                            r#"[{"tag_name":"v0.1.2","draft":false,"prerelease":false,"assets":[]}]"#,
                        ),
                        "/limited" => (
                            "403 Forbidden",
                            "X-RateLimit-Remaining: 0\r\n",
                            r#"{"message":"API rate limit exceeded"}"#,
                        ),
                        _ => ("500 Internal Server Error", "", "err"),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = reqwest::Client::new();
        let list = fetch_releases_from(&client, &format!("http://{addr}/ok"))
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].tag_name, "v0.1.2");

        let limited = fetch_releases_from(&client, &format!("http://{addr}/limited"))
            .await
            .unwrap_err();
        assert_eq!(limited.code, "update_network");
        assert!(limited.message.contains("rate limit"));

        handle.abort();
    }
}
