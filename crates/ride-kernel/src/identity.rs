//! Canonical cloud-native OCI identity, SemVer, `interface:` addressing,
//! and deterministic single-segment filesystem/protocol storage keys.

use serde::{Deserialize, Serialize};

use crate::foundation::{ModuleAddress, sha256_hex};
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

/// Canonical URI of a WIT interface package (same grammar as [`CanonicalId`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InterfaceId(String);

impl InterfaceId {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let canonical = canonicalize_id(raw, "interface id")?;
        Ok(Self(canonical))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for InterfaceId {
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

/// Returns true for reserved kernel-native module IDs (`host/<name>`).
pub fn valid_host_module_id(raw: &str) -> bool {
    let Some(name) = raw.strip_prefix("host/") else {
        return false;
    };
    !name.is_empty()
        && name.len() <= 64
        && !name.contains('/')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// Strict `MAJOR.MINOR.PATCH` semantic version (`semver::Version`).
pub use semver::Version as SemVer;

/// Parsed `"<interface_id>@<semver>"` entry from a module's `provides` list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProvidedInterface {
    pub interface: String,
    pub version: SemVer,
}

impl ProvidedInterface {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let (iface_raw, ver_raw) = trimmed
            .rsplit_once('@')
            .ok_or_else(|| format!("provides entry `{raw}` must be `<interface_url>@<semver>`"))?;
        let iface = InterfaceId::parse(iface_raw)?;
        let ver_trimmed = ver_raw.trim();
        let version = SemVer::parse(ver_trimmed.strip_prefix('v').unwrap_or(ver_trimmed))
            .map_err(|err| format!("invalid SemVer `{ver_raw}`: {err}"))?;
        Ok(Self {
            interface: iface.into_string(),
            version,
        })
    }
}

impl InterfaceId {
    pub fn into_string(self) -> String {
        self.0
    }
}

/// Strips the `"interface:"` prefix and validates the remainder as an [`InterfaceId`].
pub fn parse_interface_target(raw: &str) -> Option<&str> {
    let rest = raw.trim().strip_prefix("interface:")?;
    InterfaceId::parse(rest).ok()?;
    Some(rest)
}

/// Declarative dependency entry in `module.json` (`dependencies`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PackageDependency {
    Interface {
        interface: String,
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_impl: Option<String>,
        #[serde(default)]
        optional: bool,
    },
    Package {
        package: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default)]
        optional: bool,
    },
}

impl PackageDependency {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Interface {
                interface,
                version,
                default_impl,
                ..
            } => {
                InterfaceId::parse(interface)?;
                if version.trim().is_empty() {
                    return Err(format!(
                        "interface dependency `{interface}` must specify a non-empty version requirement"
                    ));
                }
                if let Some(def) = default_impl {
                    CanonicalId::parse(def)?;
                }
                Ok(())
            }
            Self::Package {
                package, version, ..
            } => {
                CanonicalId::parse(package)?;
                if let Some(ver) = version
                    && ver.trim().is_empty()
                {
                    return Err(format!(
                        "package dependency `{package}` has an empty version constraint"
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Canonicalizes a module or host origin (`<registry>/<repo>`, `local/<name>`, or `host/<name>`).
pub fn canonicalize_origin(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if valid_host_module_id(trimmed) {
        return Ok(trimmed.to_string());
    }
    CanonicalId::parse(trimmed).map(CanonicalId::into_string)
}

fn validate_channel_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.starts_with(':')
        && !seg.ends_with(':')
        && !seg.contains("::")
        && seg.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | ':')
        })
}

fn validate_channel_path(path: &str, raw: &str) -> Result<(), String> {
    if path.is_empty()
        || path.len() > MAX_CHANNEL_PATH_LEN
        || path.starts_with('/')
        || path.ends_with('/')
        || path.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "invalid channel path `{path}` in `{raw}` (must be 1..={MAX_CHANNEL_PATH_LEN} chars without leading/trailing `/`)"
        ));
    }
    for seg in path.split('/') {
        if !validate_channel_segment(seg) {
            return Err(format!(
                "invalid channel path segment `{seg}` in `{raw}` (allowed: `[a-z0-9._:-]`)"
            ));
        }
    }
    Ok(())
}

fn expand_self_segments(
    path: &str,
    self_origin: Option<&str>,
    raw: &str,
) -> Result<String, String> {
    if !path.split('/').any(|seg| seg == "@self") {
        return Ok(path.to_string());
    }
    let Some(origin) = self_origin else {
        return Err(format!(
            "`@self` segment in `{raw}` requires a concrete module origin"
        ));
    };
    let parts: Vec<&str> = path
        .split('/')
        .map(|seg| if seg == "@self" { origin } else { seg })
        .collect();
    Ok(parts.join("/"))
}

fn format_listen_pattern(
    origin: String,
    pat: &str,
    self_origin: Option<&str>,
    raw: &str,
) -> Result<String, String> {
    if pat.is_empty()
        || pat.len() > MAX_CHANNEL_PATH_LEN
        || pat.starts_with('/')
        || pat.ends_with('/')
        || pat.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "invalid channel pattern `{pat}` in `{raw}` (must be 1..={MAX_CHANNEL_PATH_LEN} chars without leading/trailing `/`)"
        ));
    }
    let expanded = expand_self_segments(pat, self_origin, raw)?;
    let mut prev_globstar = false;
    for seg in expanded.split('/') {
        if seg == "**" {
            if prev_globstar {
                return Err(format!(
                    "invalid channel wildcard `{raw}` (adjacent `**/**` is not allowed)"
                ));
            }
            prev_globstar = true;
            continue;
        }
        prev_globstar = false;
        if seg == "*" {
            continue;
        }
        if seg.contains('*') || !validate_channel_segment(seg) {
            return Err(format!(
                "invalid channel wildcard segment `{seg}` in `{raw}` (use exact `[a-z0-9._:-]`, `*`, or `**`)"
            ));
        }
    }
    Ok(format!("{origin}#{expanded}"))
}

/// Parses an absolute `<origin>#<path>` channel address and returns canonical `(origin, path)`.
pub fn parse_channel(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    let Some((origin_raw, path_raw)) = trimmed.split_once('#') else {
        return Err(format!(
            "channel `{raw}` must be `<origin>#<path>` (missing `#`)"
        ));
    };
    let origin = canonicalize_origin(origin_raw)?;
    validate_channel_path(path_raw, raw)?;
    Ok((origin, path_raw.to_string()))
}

/// Validates and canonicalizes an absolute `<origin>#<path>` channel address.
pub fn canonicalize_channel(raw: &str) -> Result<String, String> {
    let (origin, path) = parse_channel(raw)?;
    Ok(format!("{origin}#{path}"))
}

/// Resolves an absolute `<origin>#<path>` or relative `#<path>` channel against `module_origin`.
pub fn resolve_channel(raw: &str, module_origin: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(path) = trimmed.strip_prefix('#') {
        let origin = canonicalize_origin(module_origin)?;
        validate_channel_path(path, raw)?;
        return Ok(format!("{origin}#{path}"));
    }
    canonicalize_channel(trimmed)
}

/// Resolves a `listens` pattern (`<origin>#<path>`, `#<path>`, `#*`, `#<prefix>/*`, `<origin>#*`, `<origin>#<prefix>/*`)
/// and expands `@self` segments into canonical `module_origin`.
pub fn resolve_listen_channel(raw: &str, module_origin: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(pat) = trimmed.strip_prefix('#') {
        let self_origin = canonicalize_origin(module_origin)?;
        return format_listen_pattern(self_origin.clone(), pat, Some(&self_origin), raw);
    }
    let Some((orig, pat)) = trimmed.split_once('#') else {
        return Err(format!(
            "listen channel `{raw}` must be `<origin>#<path>`, `#<path>`, or a segment wildcard `#<prefix>/*`"
        ));
    };
    let origin = canonicalize_origin(orig)?;
    let self_origin = if pat.split('/').any(|seg| seg == "@self") {
        Some(canonicalize_origin(module_origin)?)
    } else {
        None
    };
    format_listen_pattern(origin, pat, self_origin.as_deref(), raw)
}

/// Canonicalizes an absolute channel or segment-boundary wildcard pattern (`<origin>#<path>`, `<origin>#*`, `<origin>#<prefix>/*`).
pub fn parse_channel_pattern(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let Some((orig, pat)) = trimmed.split_once('#') else {
        return Err(format!(
            "channel pattern `{raw}` must be `<origin>#<path>` or `<origin>#<prefix>/*`"
        ));
    };
    let origin = canonicalize_origin(orig)?;
    format_listen_pattern(origin, pat, None, raw)
}

/// Returns `true` when `pattern` matches `channel` using Zenoh segment-level wildcards
/// (`*` matches one segment; `**` matches zero or more segments).
pub fn channel_pattern_matches(pattern: &str, channel: &str) -> bool {
    let (Ok(pat_tail), Ok(ch_tail)) = (encode_channel_tail(pattern), encode_channel_tail(channel))
    else {
        return false;
    };
    let (Ok(pat_ke), Ok(ch_ke)) = (
        zenoh::key_expr::keyexpr::new(&pat_tail),
        zenoh::key_expr::keyexpr::new(&ch_tail),
    ) else {
        return false;
    };
    pat_ke.includes(ch_ke)
}

/// Returns `true` when `pattern` contains any segment wildcard (`*` or `**`).
pub fn is_wildcard_channel(pattern: &str) -> bool {
    pattern
        .split_once('#')
        .is_some_and(|(_, path)| path.split('/').any(|seg| seg == "*" || seg == "**"))
}

/// Specificity ranking tuple for sorting matching channel patterns:
/// exact (0) < single-segment `*` (1) < multi-segment `**` (2),
/// then more literal segments first, then longer pattern string first.
pub fn pattern_specificity_key(
    pattern: &str,
) -> (u8, std::cmp::Reverse<usize>, std::cmp::Reverse<usize>) {
    let Some((_, path)) = pattern.split_once('#') else {
        return (0, std::cmp::Reverse(0), std::cmp::Reverse(pattern.len()));
    };
    let mut has_single = false;
    let mut has_double = false;
    let mut literals = 0usize;
    for seg in path.split('/') {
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

/// Returns `true` when two canonical origins share a non-local, non-host `<registry>/<owner>` publisher prefix.
pub fn same_publisher(a: &str, b: &str) -> bool {
    if a.starts_with("local/")
        || b.starts_with("local/")
        || a.starts_with("host/")
        || b.starts_with("host/")
    {
        return false;
    }
    let Some((reg_a, rest_a)) = a.split_once('/') else {
        return false;
    };
    let Some((reg_b, rest_b)) = b.split_once('/') else {
        return false;
    };
    let Some((owner_a, tail_a)) = rest_a.split_once('/') else {
        return false;
    };
    let Some((owner_b, tail_b)) = rest_b.split_once('/') else {
        return false;
    };
    !tail_a.is_empty() && !tail_b.is_empty() && reg_a == reg_b && owner_a == owner_b
}

/// Returns `true` when `channel` addresses an extension seam (`<origin>#ext/...`).
pub fn is_ext_channel(channel: &str) -> bool {
    channel
        .split_once('#')
        .is_some_and(|(_, path)| path.starts_with("ext/"))
}

/// Returns the `<origin>` portion of `<origin>#<path>`, if `#` is present.
pub fn channel_origin(channel: &str) -> Option<&str> {
    channel.split_once('#').map(|(origin, _)| origin)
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

/// Encodes `<origin>#<path>` as `<base64(origin)>/<path>` so Zenoh KeyExpr
/// natively evaluates segment-level `*` and `**` wildcards across `<path>`.
pub fn encode_channel_tail(channel: &str) -> Result<String, String> {
    let (origin, path) = channel
        .split_once('#')
        .ok_or_else(|| format!("channel `{channel}` missing `#`"))?;
    if origin.is_empty() || path.is_empty() {
        return Err(format!("channel `{channel}` has empty origin or path"));
    }
    Ok(format!("{}/{path}", encode_seg(origin)))
}

/// Decodes `<prefix><base64(origin)>/<path>` back into canonical `<origin>#<path>`.
pub fn decode_channel_tail(prefix: &str, key_expr: &str) -> Result<String, String> {
    let rest = key_expr
        .strip_prefix(prefix)
        .ok_or_else(|| format!("key `{key_expr}` does not start with `{prefix}`"))?;
    let (origin_seg, path) = rest
        .split_once('/')
        .ok_or_else(|| format!("key `{key_expr}` missing channel path"))?;
    let origin = decode_seg(origin_seg)?;
    canonicalize_channel(&format!("{origin}#{path}"))
}

pub(crate) fn provided_interface_matches(provides: &[String], interface_id: &str) -> bool {
    provides.iter().any(|raw| {
        raw == interface_id
            || ProvidedInterface::parse(raw).is_ok_and(|parsed| parsed.interface == interface_id)
    })
}

pub fn capability_matches(
    declared: &[String],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    target_provides: &[String],
    kind: &str,
) -> bool {
    let same_module = caller == target;
    let target_iface = parse_interface_target(target.as_str());
    for cap in declared {
        if cap == "*" || cap == &format!("{kind}:*") {
            return true;
        }
        if same_module && cap == &format!("{kind}:self") {
            return true;
        }
        if let Some(iface) = target_iface {
            if cap == &format!("{kind}:interface:{iface}") {
                return true;
            }
        } else {
            if cap == &format!("{kind}:{}", target.as_str()) {
                return true;
            }
            if let Some((cap_prefix, cap_rest)) = cap.split_once(':')
                && cap_prefix == kind
                && let Some(cap_iface) = parse_interface_target(cap_rest)
                && provided_interface_matches(target_provides, cap_iface)
            {
                return true;
            }
        }
    }
    false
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
    fn provided_interface_and_dependencies_validate() {
        let p = ProvidedInterface::parse("ghcr.io/sheason2019/ride-api/provider@0.1.2").unwrap();
        assert_eq!(p.interface, "ghcr.io/sheason2019/ride-api/provider");
        assert_eq!(p.version, SemVer::new(0, 1, 2));

        assert_eq!(
            parse_interface_target("interface:ghcr.io/sheason2019/ride-api/persist"),
            Some("ghcr.io/sheason2019/ride-api/persist")
        );
        assert!(parse_interface_target("interface:not-a-url").is_none());

        let dep_iface = PackageDependency::Interface {
            interface: "ghcr.io/sheason2019/ride-api/provider".into(),
            version: "^0.1".into(),
            default_impl: Some("ghcr.io/sheason2019/ride-std-provider".into()),
            optional: false,
        };
        assert!(dep_iface.validate().is_ok());

        let dep_pkg = PackageDependency::Package {
            package: "local/helper".into(),
            version: None,
            optional: true,
        };
        assert!(dep_pkg.validate().is_ok());
    }

    #[test]
    fn channel_parsing_canonicalizes_origins_and_resolves_relative_paths() {
        assert_eq!(
            parse_channel("GHCR.IO/sheason2019/ride-std-agent#events").unwrap(),
            (
                "ghcr.io/sheason2019/ride-std-agent".to_string(),
                "events".to_string()
            )
        );
        assert_eq!(
            canonicalize_channel("127.0.0.1:5000/org/mod#ext/tool-execute").unwrap(),
            "127.0.0.1:5000/org/mod#ext/tool-execute"
        );
        assert_eq!(
            canonicalize_channel("host/kernel#link/up").unwrap(),
            "host/kernel#link/up"
        );
        assert_eq!(
            resolve_channel("#wire", "GHCR.IO/sheason2019/ride-std-ext-dispatch").unwrap(),
            "ghcr.io/sheason2019/ride-std-ext-dispatch#wire"
        );
        assert_eq!(
            resolve_channel("local/other#ping", "local/self").unwrap(),
            "local/other#ping"
        );
        assert_eq!(
            resolve_listen_channel("#*", "local/self").unwrap(),
            "local/self#*"
        );
        assert_eq!(
            resolve_listen_channel("ghcr.io/sheason2019/ride-api/agent#ext/*", "local/self")
                .unwrap(),
            "ghcr.io/sheason2019/ride-api/agent#ext/*"
        );
        assert_eq!(
            resolve_listen_channel(
                "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self",
                "GHCR.IO/sheason2019/ride-std-ext-dispatch",
            )
            .unwrap(),
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/ghcr.io/sheason2019/ride-std-ext-dispatch"
        );
        assert_eq!(
            resolve_listen_channel("#ext/sub/@self/hook", "127.0.0.1:5000/org/mod").unwrap(),
            "127.0.0.1:5000/org/mod#ext/sub/127.0.0.1:5000/org/mod/hook"
        );
        assert!(channel_pattern_matches(
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/*",
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/tool"
        ));
        assert!(!channel_pattern_matches(
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/*",
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/local/tool"
        ));
        assert!(channel_pattern_matches(
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/**",
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/local/tool"
        ));
        assert!(!channel_pattern_matches(
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/*",
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute2/local/tool"
        ));
        assert!(channel_pattern_matches(
            "local/self#events/live/*",
            "local/self#events/live/agent-1"
        ));
        assert!(channel_pattern_matches(
            "local/self#agents/*/status",
            "local/self#agents/a1/status"
        ));
        assert!(!channel_pattern_matches(
            "local/self#agents/*/status",
            "local/self#agents/a1/b2/status"
        ));
        assert!(channel_pattern_matches(
            "local/self#agents/**/status",
            "local/self#agents/status"
        ));
        assert!(channel_pattern_matches(
            "local/self#agents/**/status",
            "local/self#agents/a1/b2/status"
        ));
        assert!(channel_pattern_matches("local/self#**", "local/self#a/b/c"));
        assert!(!channel_pattern_matches("local/self#*", "local/self#"));
        assert!(!channel_pattern_matches("local/self#**", "local/self#"));
        assert!(
            pattern_specificity_key("local/self#a/b") < pattern_specificity_key("local/self#a/*")
        );
        assert!(
            pattern_specificity_key("local/self#a/*") < pattern_specificity_key("local/self#a/**")
        );
        assert!(same_publisher(
            "ghcr.io/sheason2019/ride-std-agent",
            "ghcr.io/sheason2019/ride-api/agent"
        ));
        assert!(!same_publisher(
            "ghcr.io/sheason2019/ride-std-agent",
            "ghcr.io/other/ride-api/agent"
        ));
        assert!(!same_publisher("local/a", "local/b"));
        assert!(!same_publisher("host/a", "host/b"));
        assert!(is_wildcard_channel("local/self#ext/*"));
        assert!(is_wildcard_channel("local/self#a/*/b"));
        assert!(is_wildcard_channel("local/self#**"));
        assert!(!is_wildcard_channel("local/self#ext/a"));
        assert!(is_ext_channel(
            "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest"
        ));
        assert!(!is_ext_channel("ghcr.io/sheason2019/ride-api/agent#api"));
        assert_eq!(channel_origin("host/kernel#egress"), Some("host/kernel"));

        for bad in [
            "",
            "egress",
            "ride-std::agent::api",
            "host/kernel#",
            "host/kernel#/leading",
            "host/kernel#trailing/",
            "host/kernel#a//b",
            "host/kernel#../escape",
            "host/kernel#UpperCase",
            "host/kernel#bad*name",
            "host/kernel#a#b",
            "#",
            "#bad/Upper",
        ] {
            assert!(
                resolve_channel(bad, "local/self").is_err(),
                "expected channel error for `{bad}`"
            );
        }
        for bad_pat in [
            "*",
            "local/self#a*b",
            "local/self#ext*",
            "local/self#**/**",
            "bad#*",
            "local/self#../x/*",
            "local/self#a/*/",
        ] {
            assert!(
                resolve_listen_channel(bad_pat, "local/self").is_err(),
                "expected listen pattern error for `{bad_pat}`"
            );
        }
        assert_eq!(
            resolve_listen_channel("local/self#a/*/b", "local/self").unwrap(),
            "local/self#a/*/b"
        );
        assert_eq!(
            resolve_listen_channel("#**", "local/self").unwrap(),
            "local/self#**"
        );
    }

    #[test]
    fn capability_matches_self_id_interface_and_rpc_prefixes() {
        let m1_caps = vec!["rpc:self".to_string(), "stream:self".to_string()];
        let m2_caps = vec!["rpc:interface:ghcr.io/ride/ifaces/api".to_string()];
        let m1 = ModuleAddress::new("local/m1");
        let m2 = ModuleAddress::new("local/m2");
        let api = ModuleAddress::new("ghcr.io/ride/api");
        let iface_target = ModuleAddress::new("interface:ghcr.io/ride/ifaces/api");
        let api_provides = vec!["ghcr.io/ride/ifaces/api@0.1.0".to_string()];

        assert!(capability_matches(&m1_caps, &m1, &m1, &[], "rpc"));
        assert!(capability_matches(&m1_caps, &m1, &m1, &[], "stream"));
        assert!(!capability_matches(
            &m1_caps,
            &m1,
            &api,
            &api_provides,
            "rpc"
        ));
        assert!(capability_matches(
            &m2_caps,
            &m2,
            &api,
            &api_provides,
            "rpc"
        ));
        assert!(capability_matches(&m2_caps, &m2, &iface_target, &[], "rpc"));
        assert!(!capability_matches(&m2_caps, &m2, &m1, &[], "rpc"));
    }
}
