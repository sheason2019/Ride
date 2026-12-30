use std::collections::HashSet;

use crate::error::Failure;

use super::{UpdateChannel, parse_semver};

const MANIFEST_ASSET_NAME: &str = "latest.json";
const BETA_CANDIDATE_LIMIT: usize = 5;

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

pub(super) fn release_page_url_for_version(version: Option<&str>) -> String {
    match version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(ver) => format!(
            "{}/releases/tag/v{}",
            repo_base_url(),
            ver.strip_prefix('v').unwrap_or(ver)
        ),
        None => release_page_url(),
    }
}

pub(super) fn stable_manifest_url(repo_url: &str) -> String {
    format!(
        "{}/releases/latest/download/{MANIFEST_ASSET_NAME}",
        normalize_repo_url(repo_url)
    )
}

pub(super) fn parse_releases_atom(xml: &str) -> Vec<String> {
    let mut parsed: Vec<(semver::Version, String)> = xml
        .split("<entry")
        .skip(1)
        .filter_map(|chunk| {
            let entry = chunk.split("</entry>").next().unwrap_or(chunk);
            // Inspect only <link> elements before <content> so titles/notes cannot inject tags.
            let header = entry.split("<content").next().unwrap_or(entry);
            let tag = header.split("<link").skip(1).find_map(|link| {
                let elem = link.split('>').next()?;
                let after = elem.split("/releases/tag/").nth(1)?;
                let raw = after
                    .split(|c: char| matches!(c, '"' | '\'' | '?' | '#') || c.is_ascii_whitespace())
                    .next()?;
                (!raw.is_empty()).then_some(raw)
            })?;
            let ver = parse_semver(tag).ok()?;
            ver.build.is_empty().then(|| (ver, tag.to_string()))
        })
        .collect();
    parsed.sort_by(|(va, ta), (vb, tb)| vb.cmp(va).then_with(|| tb.cmp(ta)));

    let mut seen = HashSet::new();
    parsed
        .into_iter()
        .filter_map(|(ver, tag)| seen.insert(ver).then_some(tag))
        .take(BETA_CANDIDATE_LIMIT)
        .collect()
}

fn net_err(message: impl Into<String>, url: &str) -> Failure {
    Failure {
        code: "update_network".into(),
        message: message.into(),
        detail: Some(url.to_string()),
    }
}

pub(super) async fn discover_manifest_url(
    client: &reqwest::Client,
    channel: UpdateChannel,
    repo_url: &str,
) -> Result<Option<String>, Failure> {
    let repo = normalize_repo_url(repo_url);
    if channel == UpdateChannel::Stable {
        return Ok(Some(stable_manifest_url(repo)));
    }

    let atom_url = format!("{repo}/releases.atom");
    let resp = client
        .get(&atom_url)
        .header(
            "Accept",
            "application/atom+xml, application/xml;q=0.9, */*;q=0.8",
        )
        .send()
        .await
        .map_err(|err| net_err(format!("failed to fetch release feed: {err}"), &atom_url))?;
    if !resp.status().is_success() {
        return Err(net_err(
            format!("release feed returned HTTP {}", resp.status().as_u16()),
            &atom_url,
        ));
    }
    let xml = resp
        .text()
        .await
        .map_err(|err| net_err(format!("failed to read release feed: {err}"), &atom_url))?;
    if !xml.contains("<feed") {
        return Err(net_err("release feed returned non-Atom content", &atom_url));
    }

    for tag in parse_releases_atom(&xml) {
        let url = format!("{repo}/releases/download/{tag}/{MANIFEST_ASSET_NAME}");
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|err| net_err(format!("failed to probe release manifest: {err}"), &url))?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::NO_CONTENT {
            continue;
        }
        if status.is_success() {
            return Ok(Some(url));
        }
        return Err(net_err(
            format!("release manifest probe returned HTTP {}", status.as_u16()),
            &url,
        ));
    }
    Ok(None)
}

pub(super) async fn resolve_manifest_url(
    client: &reqwest::Client,
    channel: UpdateChannel,
) -> Result<Option<String>, Failure> {
    discover_manifest_url(client, channel, repo_base_url()).await
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn mock_http(
        routes: &'static [(&'static str, u16, &'static str)],
    ) -> (String, tokio::task::JoinHandle<()>) {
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
                    let (status, body) = routes
                        .iter()
                        .find(|(p, _, _)| *p == path)
                        .map(|(_, s, b)| (*s, *b))
                        .unwrap_or((404, "not found"));
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn parses_atom_feed_and_normalizes_fork_repo_urls() {
        assert_eq!(
            stable_manifest_url("https://github.com/fork-user/Ride.git/"),
            "https://github.com/fork-user/Ride/releases/latest/download/latest.json"
        );
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <title>See https://github.com/o/r/releases/tag/v8.8.8</title>
            <link href="https://github.com/o/r/releases/tag/v0.1.2-rc.2"/>
            <content>Also https://github.com/o/r/releases/tag/v9.9.9</content>
          </entry>
          <entry><link href="https://github.com/o/r/releases/tag/ride-std-v0.2.0"/></entry>
          <entry><link href="https://github.com/o/r/releases/tag/v0.1.2"/></entry>
        </feed>"#;
        assert_eq!(parse_releases_atom(xml), vec!["v0.1.2", "v0.1.2-rc.2"]);
    }

    #[tokio::test]
    async fn discovers_stable_direct_and_probes_beta_atom_fail_closed() {
        let client = reqwest::Client::new();
        const ATOM: &str = r#"<feed>
            <entry><link href="https://github.com/o/r/releases/tag/v0.1.3-rc.1"/></entry>
            <entry><link href="https://github.com/o/r/releases/tag/v0.1.2"/></entry>
        </feed>"#;

        // Stable resolves directly without hitting the network.
        assert_eq!(
            discover_manifest_url(&client, UpdateChannel::Stable, "http://127.0.0.1:1/o/r")
                .await
                .unwrap()
                .as_deref(),
            Some("http://127.0.0.1:1/o/r/releases/latest/download/latest.json")
        );

        // Beta Atom skips 404 lacking latest.json and selects next 200 release.
        let (base, h) = mock_http(&[
            ("/releases.atom", 200, ATOM),
            ("/releases/download/v0.1.3-rc.1/latest.json", 404, ""),
            ("/releases/download/v0.1.2/latest.json", 200, "{}"),
        ])
        .await;
        assert_eq!(
            discover_manifest_url(&client, UpdateChannel::Beta, &base)
                .await
                .unwrap(),
            Some(format!("{base}/releases/download/v0.1.2/latest.json"))
        );
        h.abort();

        // Beta Atom fails closed on 503 instead of silently falling back to older v0.1.2.
        let (base, h) = mock_http(&[
            ("/releases.atom", 200, ATOM),
            ("/releases/download/v0.1.3-rc.1/latest.json", 503, ""),
            ("/releases/download/v0.1.2/latest.json", 200, "{}"),
        ])
        .await;
        assert_eq!(
            discover_manifest_url(&client, UpdateChannel::Beta, &base)
                .await
                .unwrap_err()
                .code,
            "update_network"
        );
        h.abort();

        // All-404 candidates yield Ok(None); non-Atom 200 HTML fails closed.
        let (base, h) = mock_http(&[("/releases.atom", 200, ATOM)]).await;
        assert_eq!(
            discover_manifest_url(&client, UpdateChannel::Beta, &base)
                .await
                .unwrap(),
            None
        );
        h.abort();

        let (base, h) = mock_http(&[("/releases.atom", 200, "<html>login</html>")]).await;
        assert_eq!(
            discover_manifest_url(&client, UpdateChannel::Beta, &base)
                .await
                .unwrap_err()
                .code,
            "update_network"
        );
        h.abort();
    }
}
