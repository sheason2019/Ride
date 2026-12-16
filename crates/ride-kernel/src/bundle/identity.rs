//! Canonical cloud-native OCI identity, SemVer, `interface:` addressing,
//! and deterministic single-segment filesystem/protocol storage keys.

use serde::{Deserialize, Serialize};

use super::sha256_hex;

/// Maximum length of a canonical OCI repository URL or `local/<name>` ID.
pub const MAX_CANONICAL_ID_LEN: usize = 255;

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

/// Deterministic, filesystem-safe & URL-host-safe single-segment key for a
/// canonical module ID (`<tail>--<sha256[..12]>`).
pub fn storage_key(canonical_id: &str) -> String {
    let raw_tail = canonical_id.rsplit('/').next().unwrap_or("mod");
    let mut tail: String = raw_tail
        .chars()
        .map(|c| {
            let lc = c.to_ascii_lowercase();
            if lc.is_ascii_lowercase() || lc.is_ascii_digit() || matches!(lc, '.' | '_' | '-') {
                lc
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    tail = tail.trim_matches('.').to_string();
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

/// Strict `MAJOR.MINOR.PATCH` semantic version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let core = trimmed
            .split_once(['-', '+'])
            .map_or(trimmed, |(base, _)| base);
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid SemVer `{raw}`"))?;
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid SemVer `{raw}`"))?;
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid SemVer `{raw}`"))?;
        if parts.next().is_some() {
            return Err(format!("invalid SemVer `{raw}`"));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }

    pub fn is_compatible_with(self, required: Self) -> bool {
        if self.major != required.major {
            return false;
        }
        if self.major == 0 {
            self.minor == required.minor && self.patch >= required.patch
        } else {
            (self.minor, self.patch) >= (required.minor, required.patch)
        }
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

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
        let version = SemVer::parse(ver_raw)?;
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

        let dev = CanonicalId::parse("local/hello-bundle").unwrap();
        assert_eq!(dev.as_str(), "local/hello-bundle");
        assert!(dev.is_local());
    }

    #[test]
    fn canonical_id_rejects_bare_names_tags_schemes_traversal_and_reserved_prefixes() {
        for bad in [
            "",
            "ride-std",
            "host/bundles",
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
        assert_eq!(a.storage_key(), a.storage_key());
        assert_ne!(a.storage_key(), b.storage_key());
        assert!(a.storage_key().starts_with("provider--"));
        assert!(!a.storage_key().contains('/'));
        assert!(!a.storage_key().contains(':'));
    }

    #[test]
    fn provided_interface_and_dependencies_validate() {
        let p = ProvidedInterface::parse("ghcr.io/sheason2019/ride-api/provider@0.1.2").unwrap();
        assert_eq!(p.interface, "ghcr.io/sheason2019/ride-api/provider");
        assert_eq!(
            p.version,
            SemVer {
                major: 0,
                minor: 1,
                patch: 2
            }
        );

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
}
