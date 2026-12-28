//! Build- and pack-time AsyncAPI 3.0 `$ref` dereferencer and tree-shaker.
//!
//! Resolves external references (`./...`, `../...`, and cached `oci://...`
//! module metadata documents) into a 100% self-contained `module.json` with
//! only local `#/...` references so runtime `ModuleManifest::parse` stays
//! pure, synchronous, and offline-deterministic.

mod bundler;

use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub use bundler::{
    bundle_manifest_file, collect_external_oci_specs, collect_uncached_oci_specs,
    find_external_ref, validate_self_contained,
};

/// Result of bundling an authoring-time `module.json` into a self-contained manifest.
#[derive(Debug, Clone)]
pub struct BundledManifest {
    pub json: String,
    pub value: Value,
    pub local_files_read: Vec<PathBuf>,
    pub cache_files_read: Vec<PathBuf>,
}

/// Default local cache directory for fetched `oci://` AsyncAPI metadata blobs.
pub fn default_oci_cache_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("RIDE_ASYNCAPI_CACHE_DIR")
        && !explicit.trim().is_empty()
    {
        return Some(PathBuf::from(explicit.trim()));
    }
    if let Ok(home) = std::env::var("RIDE_HOME")
        && !home.trim().is_empty()
    {
        return Some(
            PathBuf::from(home.trim())
                .join("cache")
                .join("asyncapi-oci"),
        );
    }
    let user_home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    let trimmed = user_home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(trimmed)
            .join(".ride")
            .join("cache")
            .join("asyncapi-oci"),
    )
}

/// Normalizes an `oci://` document URI (without `#fragment`) into a registry reference string.
///
/// Tagless references default to `:protocol-<default_protocol>` (e.g. `:protocol-0.1.2`).
pub fn normalize_oci_spec(raw_uri: &str, default_protocol: &str) -> Result<String, String> {
    let Some(rest) = raw_uri.strip_prefix("oci://") else {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: expected `oci://` scheme"
        ));
    };
    let spec = rest.trim();
    if spec.is_empty() || spec.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: empty or contains whitespace"
        ));
    }
    let Some((registry, repo)) = spec.split_once('/') else {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: expected `oci://<registry>/<repo>`"
        ));
    };
    if registry.is_empty() || repo.is_empty() {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: empty registry or repository"
        ));
    }
    if repo.contains("@sha256:") || repo.contains(':') {
        Ok(spec.to_string())
    } else {
        let proto = default_protocol.trim();
        let proto = if proto.is_empty() { "0.1.2" } else { proto };
        Ok(format!("{spec}:protocol-{proto}"))
    }
}

/// Deterministic cache file path for a normalized OCI spec string.
pub fn oci_cache_file(cache_dir: &Path, normalized_spec: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(normalized_spec.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    cache_dir.join(format!("{hex}.json"))
}
