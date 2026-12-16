//! OCI registry authentication and mirror resolution.

use std::collections::BTreeMap;

use oci_client::Reference;
use oci_client::client::ClientProtocol;
use oci_client::secrets::RegistryAuth;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::oci_contract::parse_sha256_digest;
use crate::host::RidePaths;
use crate::wasm::PROTOCOL_VERSION;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegistryAuthFile {
    #[serde(default)]
    pub registries: BTreeMap<String, RegistryCredentialEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegistryCredentialEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl RegistryAuthFile {
    pub fn load(paths: &RidePaths) -> Result<Self, String> {
        let path = paths.registry_auth_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        serde_json::from_str(&raw).map_err(|err| format!("{}: {err}", path.display()))
    }

    pub fn save(&self, paths: &RidePaths) -> Result<(), String> {
        let path = paths.registry_auth_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&tmp, body).map_err(|err| format!("{}: {err}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(err) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{}: {err}", path.display()));
        }
        Ok(())
    }
}

pub fn login(
    paths: &RidePaths,
    registry: &str,
    username: Option<&str>,
    secret: &str,
) -> Result<(), String> {
    let reg = normalize_registry_key(registry)?;
    if secret.is_empty() {
        return Err("registry secret or token cannot be empty".into());
    }
    let mut store = RegistryAuthFile::load(paths)?;
    let entry = match username.map(str::trim).filter(|u| !u.is_empty()) {
        Some(user) => RegistryCredentialEntry {
            username: Some(user.to_string()),
            password: Some(secret.to_string()),
            token: None,
        },
        None => RegistryCredentialEntry {
            username: None,
            password: None,
            token: Some(secret.to_string()),
        },
    };
    store.registries.insert(reg, entry);
    store.save(paths)
}

pub fn logout(paths: &RidePaths, registry: &str) -> Result<bool, String> {
    let reg = normalize_registry_key(registry)?;
    let mut store = RegistryAuthFile::load(paths)?;
    let removed = store.registries.remove(&reg).is_some();
    if removed {
        store.save(paths)?;
    }
    Ok(removed)
}

pub fn normalize_registry_key(raw: &str) -> Result<String, String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("oci://")
        .split('/')
        .next()
        .unwrap_or_default()
        .trim();
    if trimmed.is_empty() {
        return Err("registry host cannot be empty".into());
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Resolves credentials in strict priority:
/// 1. `RIDE_REGISTRY_TOKEN`
/// 2. `GITHUB_TOKEN` (strictly bound to `ghcr.io`)
/// 3. `<home>/registry-auth.json`
/// 4. `~/.docker/config.json` via `docker_credential` (desktop/server)
/// 5. Anonymous
pub fn resolve_auth(paths: &RidePaths, registry: &str) -> RegistryAuth {
    let reg = registry.trim().to_ascii_lowercase();
    if let Ok(token) = std::env::var("RIDE_REGISTRY_TOKEN")
        && !token.is_empty()
    {
        return auth_from_env_token(&token);
    }
    if reg == "ghcr.io"
        && let Ok(token) = std::env::var("GITHUB_TOKEN")
        && !token.is_empty()
    {
        return RegistryAuth::Basic("x-access-token".into(), token);
    }
    if let Ok(file) = RegistryAuthFile::load(paths)
        && let Some(entry) = file.registries.get(&reg)
    {
        if let (Some(u), Some(p)) = (&entry.username, &entry.password) {
            return RegistryAuth::Basic(u.clone(), p.clone());
        }
        if let Some(t) = &entry.token {
            return auth_from_env_token(t);
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Ok(cred) = docker_credential::get_credential(&reg) {
        return match cred {
            docker_credential::DockerCredential::UsernamePassword(u, p) => {
                RegistryAuth::Basic(u, p)
            }
            docker_credential::DockerCredential::IdentityToken(t) => {
                RegistryAuth::Basic("x-access-token".into(), t)
            }
        };
    }
    RegistryAuth::Anonymous
}

fn auth_from_env_token(raw: &str) -> RegistryAuth {
    if let Some(bearer) = raw.strip_prefix("Bearer ") {
        return RegistryAuth::Bearer(bearer.trim().to_string());
    }
    if let Some((user, pass)) = raw.split_once(':') {
        return RegistryAuth::Basic(user.to_string(), pass.to_string());
    }
    RegistryAuth::Basic("x-access-token".into(), raw.to_string())
}

pub fn load_mirrors(paths: &RidePaths) -> BTreeMap<String, String> {
    let mut mirrors = BTreeMap::new();
    if let Ok(raw) = std::fs::read_to_string(paths.config()) {
        let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(stripped)
            && let Some(Value::Object(map)) = obj.get("oci_mirrors")
        {
            for (k, v) in map {
                if let Some(val) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    mirrors.insert(k.trim().to_ascii_lowercase(), val.to_string());
                }
            }
        }
    }
    if let Ok(env_val) = std::env::var("RIDE_OCI_MIRRORS") {
        for pair in env_val.split(',') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() {
                mirrors.insert(k, v.to_string());
            }
        }
    }
    mirrors
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOciRef {
    pub registry: String,
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
    pub canonical: String,
}

impl ParsedOciRef {
    /// Logical CanonicalId of this OCI repository without tag/digest, used for Origin Binding.
    pub fn canonical_id(&self) -> String {
        format!("{}/{}", self.registry.to_ascii_lowercase(), self.repository)
    }
}

/// Returns `true` when `raw` looks like an OCI registry reference (`oci://...`,
/// `<registry-host>/<repo>...`, or `owner/repo[@tag]` GHCR shorthand).
pub fn is_oci_spec(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("oci://") {
        return true;
    }
    if trimmed.contains("://")
        || trimmed.starts_with('.')
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
        || trimmed.contains('\\')
    {
        return false;
    }
    if std::path::Path::new(trimmed).exists() {
        return false;
    }
    if trimmed.starts_with("github:") || trimmed.starts_with("github.com/") {
        return normalize_shorthand(trimmed).is_some();
    }
    let Some((first, rest)) = trimmed.split_once('/') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    if first.contains('.') || first.contains(':') {
        return true;
    }
    !trimmed.ends_with(".oci")
        && !trimmed.ends_with(".oci.tar")
        && !trimmed.ends_with(".oci.tar.gz")
        && normalize_shorthand(trimmed).is_some()
}

fn valid_gh_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn normalize_shorthand(raw: &str) -> Option<String> {
    let stripped = raw
        .trim()
        .strip_prefix("github:")
        .or_else(|| raw.trim().strip_prefix("github.com/"))
        .unwrap_or_else(|| raw.trim());
    let without_frag = stripped.split('#').next().unwrap_or(stripped);
    let (owner, rest) = without_frag.split_once('/')?;
    if !valid_gh_segment(owner) {
        return None;
    }
    if let Some((repo, dig)) = rest.split_once("@sha256:") {
        let repo = repo.trim_end_matches(".git");
        return valid_gh_segment(repo).then(|| format!("ghcr.io/{owner}/{repo}@sha256:{dig}"));
    }
    if let Some((repo, tag)) = rest.split_once('@').or_else(|| rest.split_once(':')) {
        let repo = repo.trim_end_matches(".git");
        if valid_gh_segment(repo) && !tag.is_empty() && !tag.contains('/') {
            return Some(format!("ghcr.io/{owner}/{repo}:{tag}"));
        }
        return None;
    }
    let repo = rest.trim_end_matches(".git");
    valid_gh_segment(repo).then(|| format!("ghcr.io/{owner}/{repo}"))
}

pub fn parse_oci_reference(raw: &str) -> Result<ParsedOciRef, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("OCI reference is empty".into());
    }
    let normalized;
    let without_scheme = if let Some(s) = trimmed.strip_prefix("oci://") {
        s
    } else if let Some((first, _)) = trimmed.split_once('/')
        && !first.contains('.')
        && !first.contains(':')
    {
        normalized =
            normalize_shorthand(trimmed).ok_or_else(|| format!("invalid OCI shorthand `{raw}`"))?;
        normalized.as_str()
    } else if trimmed.starts_with("github:") || trimmed.starts_with("github.com/") {
        normalized = normalize_shorthand(trimmed)
            .ok_or_else(|| format!("invalid GitHub OCI shorthand `{raw}`"))?;
        normalized.as_str()
    } else {
        trimmed
    };
    let (registry, rest) = without_scheme
        .split_once('/')
        .ok_or_else(|| format!("OCI reference `{raw}` must include `<registry>/<repository>`"))?;
    if registry.is_empty() || rest.is_empty() {
        return Err(format!("invalid OCI reference `{raw}`"));
    }
    let (repository, tag, digest) = if let Some((repo_part, dig)) = rest.split_once('@') {
        let hex = parse_sha256_digest(dig)?;
        let repo = repo_part
            .rsplit_once(':')
            .filter(|(r, _)| !r.is_empty())
            .map_or(repo_part, |(r, _)| r);
        (repo.to_string(), None, Some(format!("sha256:{hex}")))
    } else if let Some((repo_part, t)) = rest.rsplit_once(':')
        && !t.contains('/')
        && !t.is_empty()
    {
        (repo_part.to_string(), Some(t.to_string()), None)
    } else {
        (
            rest.to_string(),
            Some(format!("protocol-{PROTOCOL_VERSION}")),
            None,
        )
    };
    if repository.is_empty() || repository.ends_with('/') {
        return Err(format!("invalid repository in OCI reference `{raw}`"));
    }
    let canonical = match (&tag, &digest) {
        (_, Some(d)) => format!("{registry}/{repository}@{d}"),
        (Some(t), None) => format!("{registry}/{repository}:{t}"),
        (None, None) => unreachable!(),
    };
    Reference::try_from(canonical.as_str())
        .map_err(|err| format!("invalid OCI reference `{raw}`: {err}"))?;
    Ok(ParsedOciRef {
        registry: registry.to_string(),
        repository,
        tag,
        digest,
        canonical,
    })
}

pub(crate) fn resolve_target(
    parsed: &ParsedOciRef,
    mirrors: &BTreeMap<String, String>,
) -> Result<(Reference, ClientProtocol), String> {
    let reg_lower = parsed.registry.to_ascii_lowercase();
    let (scheme_override, target_registry, target_repo) =
        if let Some(mirror) = mirrors.get(&reg_lower) {
            parse_mirror_target(mirror, &parsed.repository)?
        } else {
            (None, parsed.registry.clone(), parsed.repository.clone())
        };
    let ref_str = match (&parsed.tag, &parsed.digest) {
        (_, Some(d)) => format!("{target_registry}/{target_repo}@{d}"),
        (Some(t), None) => format!("{target_registry}/{target_repo}:{t}"),
        (None, None) => format!("{target_registry}/{target_repo}:protocol-{PROTOCOL_VERSION}"),
    };
    let oci_ref = Reference::try_from(ref_str.as_str())
        .map_err(|err| format!("invalid target OCI reference `{ref_str}`: {err}"))?;
    let is_http =
        scheme_override.as_deref() == Some("http") || is_insecure_registry(&target_registry);
    let protocol = if is_http {
        ClientProtocol::HttpsExcept(vec![target_registry])
    } else {
        ClientProtocol::Https
    };
    Ok((oci_ref, protocol))
}

fn parse_mirror_target(
    mirror: &str,
    orig_repo: &str,
) -> Result<(Option<String>, String, String), String> {
    let trimmed = mirror.trim().trim_end_matches('/');
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
        (Some("http".to_string()), r)
    } else if let Some(r) = trimmed.strip_prefix("https://") {
        (Some("https".to_string()), r)
    } else {
        (None, trimmed)
    };
    let (host, prefix) = match rest.split_once('/') {
        Some((h, p)) if !p.is_empty() => (h.to_string(), Some(p.trim_matches('/'))),
        Some((h, _)) => (h.to_string(), None),
        None => (rest.to_string(), None),
    };
    if host.is_empty() {
        return Err(format!("invalid OCI mirror `{mirror}`"));
    }
    let repo = match prefix {
        Some(p) => format!("{p}/{orig_repo}"),
        None => orig_repo.to_string(),
    };
    Ok((scheme, host, repo))
}

fn is_insecure_registry(registry: &str) -> bool {
    let host = registry.split(':').next().unwrap_or(registry);
    if matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]") {
        return true;
    }
    std::env::var("RIDE_OCI_INSECURE_REGISTRIES")
        .ok()
        .map(|val| {
            val.split(',')
                .any(|item| item.trim().eq_ignore_ascii_case(registry))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_logout_and_resolve_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        login(
            &paths,
            "https://ghcr.io/owner/repo",
            Some("alice"),
            "s3cr3t",
        )
        .unwrap();
        let auth = resolve_auth(&paths, "ghcr.io");
        // Only checks non-anonymous when env overrides are absent.
        if std::env::var("RIDE_REGISTRY_TOKEN").is_err() && std::env::var("GITHUB_TOKEN").is_err() {
            assert_eq!(auth, RegistryAuth::Basic("alice".into(), "s3cr3t".into()));
        }
        assert!(logout(&paths, "ghcr.io").unwrap());
        assert!(!logout(&paths, "ghcr.io").unwrap());
    }

    #[test]
    fn oci_spec_detection_and_parsing() {
        assert!(is_oci_spec("ghcr.io/ride/ride-std"));
        assert!(is_oci_spec("oci://localhost:5000/ride/std:v1"));
        assert!(is_oci_spec(
            "127.0.0.1:5000/bundle@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ));
        assert!(is_oci_spec("owner/repo"));
        assert!(is_oci_spec("github:owner/repo@v0.2.0"));
        assert!(!is_oci_spec("https://example.com/bundle.oci.tar"));
        assert!(!is_oci_spec("./dist/ride-std.oci.tar"));

        let gh = parse_oci_reference("owner/repo").unwrap();
        assert_eq!(
            gh.canonical,
            format!("ghcr.io/owner/repo:protocol-{PROTOCOL_VERSION}")
        );
        let gh_tag = parse_oci_reference("owner/repo@v0.2.0").unwrap();
        assert_eq!(gh_tag.canonical, "ghcr.io/owner/repo:v0.2.0");

        let parsed = parse_oci_reference("ghcr.io/ride/ride-std").unwrap();
        assert_eq!(parsed.registry, "ghcr.io");
        assert_eq!(parsed.repository, "ride/ride-std");
        assert_eq!(
            parsed.canonical,
            format!("ghcr.io/ride/ride-std:protocol-{PROTOCOL_VERSION}")
        );

        let digest_ref = "oci://127.0.0.1:5000/org/std@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let parsed_dig = parse_oci_reference(digest_ref).unwrap();
        assert!(parsed_dig.tag.is_none());
        assert_eq!(
            parsed_dig.digest.as_deref(),
            Some("sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
    }
}
