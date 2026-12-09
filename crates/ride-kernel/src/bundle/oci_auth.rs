//! OCI registry authentication and mirror resolution.

use std::collections::BTreeMap;

use oci_client::secrets::RegistryAuth;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host::RidePaths;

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
}
