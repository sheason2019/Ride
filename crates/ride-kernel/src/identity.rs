//! Canonical cloud-native OCI identity, Cargo-style SemVer compatibility,
//! channel addressing, and deterministic single-segment storage keys.

use serde::{Deserialize, Serialize};

use crate::foundation::sha256_hex;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Maximum length of a canonical OCI repository URL or `local/<name>` ID.
pub const MAX_CANONICAL_ID_LEN: usize = 255;

/// Maximum length of the `<path>` portion of a `<origin>#<path>` channel address.
pub const MAX_CHANNEL_PATH_LEN: usize = 256;

/// Reserved origin for kernel-owned bus and network channels.
pub use crate::foundation::KERNEL_ORIGIN;

/// Canonical logical identity of a Ride module package or WIT interface.
///
/// Forms:
/// - Remote OCI repository URL without tag/digest, e.g. `ghcr.io/sheason2019/ride-agent`
///   or `127.0.0.1:5000/org/mod` (registry host is canonicalized to lowercase).
/// - Unpublished local development package: `local/<name>` (single segment).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CanonicalId(String);

impl CanonicalId {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let canonical = canonicalize_id(raw, "module id")?;
        Ok(Self(canonical))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    pub fn is_local(&self) -> bool {
        self.0.starts_with("local/")
    }

    pub fn storage_key(&self) -> String {
        storage_key(&self.0)
    }
}

impl std::fmt::Display for CanonicalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn canonicalize_id(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CANONICAL_ID_LEN {
        return Err(format!(
            "{label} must be 1 to {MAX_CANONICAL_ID_LEN} characters, got `{raw}`"
        ));
    }
    if trimmed.contains("://")
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "{label} `{raw}` must be a clean `<registry>/<repo>` or `local/<name>` without scheme, tag, digest, or query"
        ));
    }
    let Some((first, rest)) = trimmed.split_once('/') else {
        return Err(format!(
            "{label} `{raw}` must be a canonical `<registry>/<repo>` URL or `local/<name>`"
        ));
    };
    let first_lower = first.to_ascii_lowercase();
    if first_lower == "host" || first_lower == "shell" {
        return Err(format!(
            "{label} `{raw}` uses reserved namespace `{first_lower}/`"
        ));
    }
    if first_lower == "local" {
        if rest.contains('/') {
            return Err(format!(
                "local {label} `{raw}` must use a single `local/<name>` segment"
            ));
        }
        validate_repo_segment(rest, 64, raw, label)?;
        return Ok(format!("local/{rest}"));
    }
    if !(first_lower.contains('.') || first_lower.contains(':')) {
        return Err(format!(
            "{label} `{raw}` must specify a registry host (with `.` or `:port`) or `local/<name>`"
        ));
    }
    validate_registry_host(&first_lower, raw, label)?;
    let mut normalized_segments = Vec::new();
    for seg in rest.split('/') {
        if seg.contains(':') {
            return Err(format!(
                "{label} `{raw}` must not include a tag (`:tag`); specify repository path only"
            ));
        }
        validate_repo_segment(seg, 128, raw, label)?;
        normalized_segments.push(seg);
    }
    if normalized_segments.is_empty() {
        return Err(format!("{label} `{raw}` is missing repository segments"));
    }
    Ok(format!("{first_lower}/{}", normalized_segments.join("/")))
}

fn validate_registry_host(host_and_port: &str, raw: &str, label: &str) -> Result<(), String> {
    let (host, port_opt) = match host_and_port.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_and_port, None),
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.contains("..")
        || !host
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-'))
    {
        return Err(format!("invalid registry host `{host}` in {label} `{raw}`"));
    }
    if let Some(port) = port_opt
        && (port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(format!(
            "invalid registry port `:{port}` in {label} `{raw}`"
        ));
    }
    Ok(())
}

fn validate_repo_segment(seg: &str, max_len: usize, raw: &str, label: &str) -> Result<(), String> {
    if seg.is_empty() || seg.len() > max_len || seg == "." || seg == ".." || seg.contains("..") {
        return Err(format!("invalid segment `{seg}` in {label} `{raw}`"));
    }
    let mut chars = seg.chars();
    let first = chars.next().expect("checked non-empty");
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "segment `{seg}` in {label} `{raw}` must start with a lowercase letter or digit"
        ));
    }
    if !seg
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "segment `{seg}` in {label} `{raw}` may only use `[a-z0-9._-]`"
        ));
    }
    Ok(())
}

/// Deterministic, filesystem-safe & RFC 1123 single-DNS-label key for a
/// canonical module ID (`<tail>--<sha256[..12]>`).
pub fn storage_key(canonical_id: &str) -> String {
    let raw_tail = canonical_id.rsplit('/').next().unwrap_or("mod");
    let mut tail: String = raw_tail
        .chars()
        .map(|c| {
            let lc = c.to_ascii_lowercase();
            if lc.is_ascii_lowercase() || lc.is_ascii_digit() || lc == '-' {
                lc
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    tail = tail.trim_matches('-').to_string();
    if tail.is_empty() {
        tail.push_str("mod");
    }
    let digest = sha256_hex(canonical_id.as_bytes());
    format!("{tail}--{}", &digest[..12])
}

/// Strict `MAJOR.MINOR.PATCH` semantic version (`semver::Version`).
pub use semver::Version as SemVer;

/// Evaluates whether `installed_raw` satisfies a Cargo-style SemVer requirement
/// (`semver::VersionReq`, where bare `"0.1.0"` means caret `^0.1.0`, i.e.
/// `>=0.1.0, <0.2.0`; `"1.2.3"` means `>=1.2.3, <2.0.0`; `"0.0.3"` means
/// `>=0.0.3, <0.0.4`).
///
/// Pre-release installed versions (e.g. `0.1.2-dev.4`) also satisfy compatible
/// ranges such as `0.1.0` when their release core (`0.1.2`) falls inside the
/// range and the version itself is not below any comparator's lower bound.
pub fn version_satisfies(installed_raw: &str, req_raw: &str) -> bool {
    let trimmed_req = req_raw.trim();
    if trimmed_req.is_empty() || trimmed_req == "*" {
        return true;
    }
    let trimmed_ver = installed_raw.trim();
    let Ok(ver) = SemVer::parse(trimmed_ver.strip_prefix('v').unwrap_or(trimmed_ver)) else {
        return false;
    };
    let Ok(req) = semver::VersionReq::parse(trimmed_req) else {
        return false;
    };
    if req.matches(&ver) {
        return true;
    }
    if ver.pre.is_empty() {
        return false;
    }
    let core = SemVer::new(ver.major, ver.minor, ver.patch);
    if !req.matches(&core) {
        return false;
    }
    req.comparators.iter().all(|c| {
        let lower = SemVer {
            major: c.major,
            minor: c.minor.unwrap_or(0),
            patch: c.patch.unwrap_or(0),
            pre: c.pre.clone(),
            build: semver::BuildMetadata::EMPTY,
        };
        match c.op {
            semver::Op::Greater => ver > lower,
            semver::Op::GreaterEq | semver::Op::Caret | semver::Op::Tilde => ver >= lower,
            semver::Op::Less | semver::Op::LessEq | semver::Op::Wildcard => true,
            _ => false,
        }
    })
}

/// Declarative dependency entry in `module.json` (`dependencies`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PackageDependency {
    pub package: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub optional: bool,
}

impl PackageDependency {
    pub fn validate(&self) -> Result<(), String> {
        CanonicalId::parse(&self.package)?;
        if let Some(ver) = &self.version {
            let trimmed = ver.trim();
            if trimmed.is_empty() {
                return Err(format!(
                    "package dependency `{}` has an empty version constraint",
                    self.package
                ));
            }
            if trimmed != "*" {
                semver::VersionReq::parse(trimmed).map_err(|err| {
                    format!(
                        "package dependency `{}` has invalid SemVer requirement `{ver}`: {err}",
                        self.package
                    )
                })?;
            }
        }
        Ok(())
    }

    pub fn matches_version(&self, installed_version: &str) -> bool {
        match self.version.as_deref() {
            None => true,
            Some(req) => version_satisfies(installed_version, req),
        }
    }
}

fn validate_channel_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.starts_with(':')
        && !seg.ends_with(':')
        && !seg.contains("::")
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
}

fn validate_channel_namespace(ns: &str, raw: &str) -> Result<(), String> {
    if ns.is_empty()
        || ns == "."
        || ns == ".."
        || !ns
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "invalid channel namespace `{ns}` in `{raw}` (allowed: `[a-z0-9._-]`)"
        ));
    }
    Ok(())
}

/// Validates and canonicalizes a concrete `<namespace>/<path>` channel address
/// (at least two `/`-separated segments, no wildcards, no `#`, no `?`).
pub fn canonicalize_channel(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_CHANNEL_PATH_LEN
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains('#')
        || trimmed.contains('?')
        || trimmed.contains('*')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "invalid channel `{raw}` (expected `<namespace>/<path>`, 2+ segments, no wildcards)"
        ));
    }
    let Some((ns, rest)) = trimmed.split_once('/') else {
        return Err(format!(
            "channel `{raw}` must contain at least one `/` (`<namespace>/<path>`)"
        ));
    };
    validate_channel_namespace(ns, raw)?;
    for seg in rest.split('/') {
        if !validate_channel_segment(seg) {
            return Err(format!(
                "invalid channel segment `{seg}` in `{raw}` (allowed: `[a-zA-Z0-9._:-]`)"
            ));
        }
    }
    Ok(raw.trim().to_string())
}

fn split_validated_channel_head<'a>(
    raw: &'a str,
    label: &str,
) -> Result<(&'a str, &'a str), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_CHANNEL_PATH_LEN
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains('#')
        || trimmed.contains('?')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "invalid {label} `{raw}` (expected `<namespace>/<path>`)"
        ));
    }
    let Some((ns, rest)) = trimmed.split_once('/') else {
        return Err(format!(
            "{label} `{raw}` must contain at least one `/` (`<namespace>/<path>`)"
        ));
    };
    validate_channel_namespace(ns, raw)?;
    Ok((ns, rest))
}

/// Parses an AsyncAPI channel `address` template (allowing `{param}` single-segment
/// placeholders) and compiles it to a segment wildcard pattern (`*` single-segment,
/// trailing `**` multi-segment).
pub fn compile_address_template(raw: &str) -> Result<String, String> {
    let (ns, rest) = split_validated_channel_head(raw, "AsyncAPI channel address")?;
    let mut out = Vec::new();
    out.push(ns);
    let rest_segs: Vec<&str> = rest.split('/').collect();
    for (idx, seg) in rest_segs.iter().copied().enumerate() {
        if seg.starts_with('{') && seg.ends_with('}') && seg.len() > 2 {
            let inner = &seg[1..seg.len() - 1];
            if !inner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                return Err(format!(
                    "invalid template parameter `{seg}` in channel address `{raw}`"
                ));
            }
            out.push("*");
            continue;
        }
        if seg == "**" {
            if idx + 1 != rest_segs.len() {
                return Err(format!(
                    "invalid channel address `{raw}` (`**` is only allowed as the trailing segment)"
                ));
            }
            out.push(seg);
            continue;
        }
        if seg == "*" {
            out.push(seg);
            continue;
        }
        if !validate_channel_segment(seg) {
            return Err(format!(
                "invalid channel address segment `{seg}` in `{raw}`"
            ));
        }
        out.push(seg);
    }
    Ok(out.join("/"))
}

/// Canonicalizes a channel or segment-boundary wildcard pattern (`<namespace>/<path>`,
/// `<namespace>/<prefix>/*`, `<namespace>/**`). Multi-segment `**` is restricted to the
/// trailing segment so patterns map 1:1 to MQTT (`+`/`#`), NATS (`*`/`>`), and Zenoh.
pub fn parse_channel_pattern(raw: &str) -> Result<String, String> {
    let (_ns, rest) = split_validated_channel_head(raw, "channel pattern")?;
    let segs: Vec<&str> = rest.split('/').collect();
    for (idx, seg) in segs.iter().copied().enumerate() {
        if seg == "**" {
            if idx + 1 != segs.len() {
                return Err(format!(
                    "invalid channel wildcard `{raw}` (`**` is only allowed as the trailing segment)"
                ));
            }
            continue;
        }
        if seg == "*" {
            continue;
        }
        if seg.contains('*') || !validate_channel_segment(seg) {
            return Err(format!(
                "invalid channel wildcard segment `{seg}` in `{raw}`"
            ));
        }
    }
    Ok(raw.trim().to_string())
}

fn split_non_empty_segments(raw: &str) -> Option<Vec<&str>> {
    if raw.is_empty() || raw.starts_with('/') || raw.ends_with('/') {
        return None;
    }
    let segs: Vec<&str> = raw.split('/').collect();
    if segs.iter().any(|s| s.is_empty()) {
        return None;
    }
    Some(segs)
}

/// Returns `true` when `pattern` matches `channel` using segment-level wildcards
/// (`*` matches one segment; `**` matches zero or more segments).
pub fn channel_pattern_matches(pattern: &str, channel: &str) -> bool {
    let (Some(pat), Some(ch)) = (
        split_non_empty_segments(pattern),
        split_non_empty_segments(channel),
    ) else {
        return false;
    };
    let (m, n) = (pat.len(), ch.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[m][n] = true;
    for i in (0..m).rev() {
        if pat[i] == "**" {
            dp[i][n] = dp[i + 1][n];
        }
    }
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = match pat[i] {
                "**" => dp[i + 1][j] || dp[i][j + 1],
                "*" => ch[j] != "**" && dp[i + 1][j + 1],
                lit => lit == ch[j] && dp[i + 1][j + 1],
            };
        }
    }
    dp[0][0]
}

/// Returns `true` when two segment-wildcard patterns (`*` / `**`) share at least
/// one matching concrete topic.
pub fn patterns_overlap(a: &str, b: &str) -> bool {
    let (Some(sa), Some(sb)) = (split_non_empty_segments(a), split_non_empty_segments(b)) else {
        return false;
    };
    let (m, n) = (sa.len(), sb.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[m][n] = true;
    for i in (0..m).rev() {
        if sa[i] == "**" {
            dp[i][n] = dp[i + 1][n];
        }
    }
    for j in (0..n).rev() {
        if sb[j] == "**" {
            dp[m][j] = dp[m][j + 1];
        }
    }
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if sa[i] == "**" || sb[j] == "**" {
                (sa[i] == "**" && (dp[i + 1][j] || dp[i][j + 1]))
                    || (sb[j] == "**" && (dp[i][j + 1] || dp[i + 1][j]))
            } else {
                (sa[i] == "*" || sb[j] == "*" || sa[i] == sb[j]) && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

/// Returns `true` when `pattern` contains any segment wildcard (`*` or `**`).
pub fn is_wildcard_channel(pattern: &str) -> bool {
    pattern.split('/').any(|seg| seg == "*" || seg == "**")
}

/// Specificity ranking tuple for sorting matching channel patterns:
/// exact (0) < single-segment `*` (1) < multi-segment `**` (2),
/// then more literal segments first, then longer pattern string first.
pub fn pattern_specificity_key(
    pattern: &str,
) -> (u8, std::cmp::Reverse<usize>, std::cmp::Reverse<usize>) {
    let mut has_single = false;
    let mut has_double = false;
    let mut literals = 0usize;
    for seg in pattern.split('/') {
        match seg {
            "**" => has_double = true,
            "*" => has_single = true,
            _ => literals += 1,
        }
    }
    let tier = if has_double {
        2
    } else if has_single {
        1
    } else {
        0
    };
    (
        tier,
        std::cmp::Reverse(literals),
        std::cmp::Reverse(pattern.len()),
    )
}

pub fn encode_seg(raw: &str) -> String {
    URL_SAFE_NO_PAD.encode(raw.as_bytes())
}

pub fn decode_seg(seg: &str) -> Result<String, String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(seg)
        .map_err(|err| format!("invalid key segment `{seg}`: {err}"))?;
    String::from_utf8(bytes).map_err(|err| format!("non-utf8 key segment `{seg}`: {err}"))
}

/// Decodes `<prefix><namespace>/<path>` back into a canonical `<namespace>/<path>` channel.
pub fn decode_channel_tail(prefix: &str, key_expr: &str) -> Result<String, String> {
    let rest = key_expr
        .strip_prefix(prefix)
        .ok_or_else(|| format!("key `{key_expr}` does not start with `{prefix}`"))?;
    canonicalize_channel(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_id_accepts_remote_urls_with_ports_nested_paths_and_local_prefix() {
        let gh = CanonicalId::parse("GHCR.IO/sheason2019/ride-agent").unwrap();
        assert_eq!(gh.as_str(), "ghcr.io/sheason2019/ride-agent");
        assert!(!gh.is_local());

        let local_reg = CanonicalId::parse("127.0.0.1:5000/team/sub/custom_mod.v1").unwrap();
        assert_eq!(local_reg.as_str(), "127.0.0.1:5000/team/sub/custom_mod.v1");

        let localhost_reg = CanonicalId::parse("localhost:5000/dev/agent").unwrap();
        assert_eq!(localhost_reg.as_str(), "localhost:5000/dev/agent");

        let dev = CanonicalId::parse("local/hello-module").unwrap();
        assert_eq!(dev.as_str(), "local/hello-module");
        assert!(dev.is_local());
    }

    #[test]
    fn canonical_id_rejects_bare_names_tags_schemes_traversal_and_reserved_prefixes() {
        for bad in [
            "",
            "ride-std",
            "host/modules",
            "shell/ui",
            "local/a/b",
            "https://ghcr.io/org/mod",
            "ghcr.io/org/mod:0.4.0",
            "ghcr.io/org/mod@sha256:aaaa",
            "ghcr.io/../evil",
            "ghcr.io/Org/Uppercase",
            "myorg/repo-without-host",
            "ghcr.io/org/mod?q=1",
        ] {
            assert!(
                CanonicalId::parse(bad).is_err(),
                "expected rejection for `{bad}`"
            );
        }
    }

    #[test]
    fn storage_key_is_deterministic_safe_and_disambiguates_same_tails() {
        let a = CanonicalId::parse("ghcr.io/alice/provider").unwrap();
        let b = CanonicalId::parse("registry.corp.internal:5000/bob/provider").unwrap();
        let dotted = CanonicalId::parse("local/foo.bar_baz").unwrap();
        assert_eq!(a.storage_key(), a.storage_key());
        assert_ne!(a.storage_key(), b.storage_key());
        assert!(a.storage_key().starts_with("provider--"));
        assert!(!a.storage_key().contains('/'));
        assert!(!a.storage_key().contains(':'));
        assert!(crate::locator::is_valid_dns_label(&a.storage_key()));
        assert!(crate::locator::is_valid_dns_label(&dotted.storage_key()));
        assert!(dotted.storage_key().starts_with("foo-bar-baz--"));
    }

    #[test]
    fn package_dependencies_and_cargo_semver_validate() {
        let dep_req = PackageDependency {
            package: "ghcr.io/sheason2019/ride-std-provider".into(),
            version: Some("0.1.0".into()),
            optional: false,
        };
        assert!(dep_req.validate().is_ok());
        assert!(dep_req.matches_version("0.1.0"));
        assert!(dep_req.matches_version("0.1.2-dev.4"));
        assert!(dep_req.matches_version("0.1.9"));
        assert!(!dep_req.matches_version("0.0.9"));
        assert!(!dep_req.matches_version("0.1.0-dev.1"));
        assert!(!dep_req.matches_version("0.2.0-dev.1"));
        assert!(!dep_req.matches_version("0.2.0"));

        let dep_pkg = PackageDependency {
            package: "local/helper".into(),
            version: None,
            optional: true,
        };
        assert!(dep_pkg.validate().is_ok());
        assert!(dep_pkg.matches_version("9.9.9"));

        assert!(version_satisfies("1.5.0", "1.2.3"));
        assert!(version_satisfies("1.5.0-dev.1", "1.2.3"));
        assert!(!version_satisfies("2.0.0", "1.2.3"));
        assert!(!version_satisfies("2.0.0-alpha.1", "1.2.3"));
        assert!(version_satisfies("0.0.3", "0.0.3"));
        assert!(!version_satisfies("0.0.4", "0.0.3"));
        assert!(!version_satisfies("0.1.2-dev.4", "=0.1.2"));
        assert!(version_satisfies("0.1.2-dev.4", "0.1.2-dev.4"));
        assert!(version_satisfies("0.1.3-dev.1", "0.1.2-dev.4"));
        assert!(!version_satisfies("0.1.2-dev.4", "0.1.2"));
        assert!(!version_satisfies("0.1.2", "not-a-req"));

        let bad_req = PackageDependency {
            package: "local/helper".into(),
            version: Some("not-semver".into()),
            optional: false,
        };
        assert!(bad_req.validate().is_err());
    }

    #[test]
    fn channel_parsing_validates_slash_delimited_addresses_and_patterns() {
        assert_eq!(
            canonicalize_channel("peer/session/control").unwrap(),
            "peer/session/control"
        );
        assert_eq!(
            canonicalize_channel("kernel/host/fs").unwrap(),
            "kernel/host/fs"
        );
        assert_eq!(
            canonicalize_channel("agent/events/live/agent-1").unwrap(),
            "agent/events/live/agent-1"
        );
        assert!(channel_pattern_matches(
            "agent/ext/*",
            "agent/ext/prompt-ingest"
        ));
        assert!(!channel_pattern_matches(
            "agent/ext/*",
            "agent/ext/nested/item"
        ));
        assert!(channel_pattern_matches(
            "agent/events/live/*",
            "agent/events/live/agent-1"
        ));
        assert!(channel_pattern_matches(
            "agents/*/status",
            "agents/a1/status"
        ));
        assert!(!channel_pattern_matches(
            "agents/*/status",
            "agents/a1/b2/status"
        ));
        assert!(
            pattern_specificity_key("agent/events/live/a1")
                < pattern_specificity_key("agent/events/live/*")
        );
        assert!(is_wildcard_channel("agent/ext/*"));
        assert!(is_wildcard_channel("agents/*/status"));
        assert!(!is_wildcard_channel("agent/ext/a"));

        for bad in [
            "",
            "egress",
            "ride-std::agent::api",
            "host/kernel#link/up",
            "/leading",
            "trailing/",
            "a//b",
            "../escape",
            "a/bad*name",
        ] {
            assert!(
                canonicalize_channel(bad).is_err(),
                "expected channel error for `{bad}`"
            );
        }
        for bad_pat in [
            "*", "a/b*c", "a/ext*", "a/../x/*", "a/*/", "a/**/b", "a/**/**",
        ] {
            assert!(
                parse_channel_pattern(bad_pat).is_err(),
                "expected channel pattern error for `{bad_pat}`"
            );
        }
        assert_eq!(
            parse_channel_pattern("agents/*/status").unwrap(),
            "agents/*/status"
        );
        assert_eq!(
            parse_channel_pattern("agent/ext/**").unwrap(),
            "agent/ext/**"
        );
        assert!(channel_pattern_matches("agent/ext/**", "agent/ext"));
        assert!(channel_pattern_matches("agent/ext/**", "agent/ext/a/b"));
        assert!(channel_pattern_matches("agent/ext/**", "agent/ext/*"));
        assert!(!channel_pattern_matches("agent/ext/*", "agent/ext/**"));
        assert!(patterns_overlap("agent/ext/**", "agent/ext/tool/run"));
        assert!(patterns_overlap("agent/ext/tool/run", "agent/ext/**"));
        assert!(patterns_overlap("kernel/**", "kernel/permissions/pending"));
        assert!(patterns_overlap("**", "kernel/permissions/pending"));
        assert!(patterns_overlap(
            "*/permissions/pending",
            "kernel/permissions/pending"
        ));
        assert!(patterns_overlap("a/*/c", "a/b/*"));
        assert!(!patterns_overlap("a/*", "a/b/c"));
        assert!(!patterns_overlap("a/b", "a/c"));
    }
}
