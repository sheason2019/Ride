//! Remote OCI Registry v2 pull, manifest inspection, mirror rewriting, and CAS staging.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use futures::stream::{self, StreamExt};
use oci_client::client::{ClientConfig, ClientProtocol};
use oci_client::manifest::OciDescriptor;
use oci_client::{Client, Reference};
use oci_spec::image::ImageIndex;
use serde::{Deserialize, Serialize};

use super::cas::BlobCas;
use super::layout::stage_from_cas;
use super::oci_auth::{load_mirrors, resolve_auth};
use super::oci_contract::{
    MAX_CONFIG_BYTES, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, OciLayerPlan,
    RIDE_BUNDLE_ARTIFACT_TYPE, ValidatedOciManifest, parse_and_validate_manifest,
    parse_sha256_digest, validate_config_and_layers,
};
use super::sha256_hex;
use crate::host::RidePaths;
use crate::wasm::{BundleManifest, DangerousPermission, ModuleTarget, PROTOCOL_VERSION};

const LAYER_CONCURRENCY: usize = 4;
const MAX_429_RETRIES: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteBundlePreview {
    pub name: String,
    pub version: String,
    pub protocol: String,
    pub reference: String,
    pub digest: String,
    pub config_digest: String,
    pub dangerous_permissions: Vec<DangerousPermission>,
    pub modules: Vec<String>,
    pub total_layer_bytes: u64,
    pub missing_layer_bytes: u64,
    pub layer_count: usize,
    pub missing_layer_count: usize,
    pub signed: bool,
}

#[derive(Debug)]
pub struct PulledOciBundle {
    pub reference: String,
    pub manifest_digest: String,
    pub config_digest: String,
    pub bundle_manifest: BundleManifest,
    pub staging_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOciRef {
    pub registry: String,
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
    pub canonical: String,
}

/// Returns `true` when `raw` looks like an OCI registry reference (`oci://...`
/// or `<registry-host>/<repo>...`).
pub fn is_oci_spec(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("oci://") {
        return true;
    }
    if trimmed.contains("://")
        || trimmed.starts_with("github:")
        || trimmed.starts_with("github.com/")
        || trimmed.starts_with('.')
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
    {
        return false;
    }
    let Some((first, rest)) = trimmed.split_once('/') else {
        return false;
    };
    !rest.is_empty()
        && (first.contains('.') || first.contains(':'))
        && !std::path::Path::new(trimmed).exists()
}

pub fn parse_oci_reference(raw: &str) -> Result<ParsedOciRef, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("OCI reference is empty".into());
    }
    let without_scheme = trimmed.strip_prefix("oci://").unwrap_or(trimmed);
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

fn resolve_target(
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

fn build_client(protocol: ClientProtocol) -> Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::new(ClientConfig {
        protocol,
        read_timeout: Some(Duration::from_secs(60)),
        connect_timeout: Some(Duration::from_secs(15)),
        max_concurrent_download: LAYER_CONCURRENCY,
        ..Default::default()
    })
}

async fn retry_on_429<T, F, Fut>(mut op: F) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = oci_client::errors::Result<T>>,
{
    let delays_ms = [150u64, 400, 900];
    let mut attempt = 0usize;
    loop {
        match op().await {
            Ok(val) => return Ok(val),
            Err(err) => {
                let is_429 = matches!(
                    err,
                    oci_client::errors::OciDistributionError::ServerError { code: 429, .. }
                ) || err.to_string().contains("429");
                if is_429 && attempt < MAX_429_RETRIES {
                    tokio::time::sleep(Duration::from_millis(delays_ms[attempt])).await;
                    attempt += 1;
                    continue;
                }
                return Err(format!("OCI registry request failed: {err}"));
            }
        }
    }
}

struct FetchedManifest {
    manifest_bytes: Vec<u8>,
    validated: ValidatedOciManifest,
    bundle_manifest: BundleManifest,
}

async fn fetch_and_validate_manifest(
    client: &Client,
    oci_ref: &Reference,
    auth: &oci_client::secrets::RegistryAuth,
    cas: &BlobCas,
) -> Result<FetchedManifest, String> {
    let accepted = [OCI_MANIFEST_MEDIA_TYPE, OCI_INDEX_MEDIA_TYPE];
    let (raw_bytes, server_digest) =
        retry_on_429(|| async { client.pull_manifest_raw(oci_ref, auth, &accepted).await }).await?;
    let expected_hex = oci_ref
        .digest()
        .or(Some(server_digest.as_str()))
        .and_then(|d| parse_sha256_digest(d).ok());

    let (manifest_bytes, expected_manifest_hex) = if let Ok(index) =
        ImageIndex::from_reader(raw_bytes.as_ref())
        && !index.manifests().is_empty()
    {
        let desc = index
            .manifests()
            .iter()
            .find(|m| {
                m.artifact_type().as_ref().map(|t| t.to_string()).as_deref()
                    == Some(RIDE_BUNDLE_ARTIFACT_TYPE)
            })
            .or_else(|| index.manifests().first())
            .ok_or_else(|| "OCI image index contains no manifests".to_string())?;
        let child_hex = parse_sha256_digest(desc.digest().as_ref())?;
        let child_ref = oci_ref.clone_with_digest(format!("sha256:{child_hex}"));
        let (child_bytes, _) = retry_on_429(|| async {
            client
                .pull_manifest_raw(&child_ref, auth, &[OCI_MANIFEST_MEDIA_TYPE])
                .await
        })
        .await?;
        (child_bytes.to_vec(), Some(child_hex))
    } else {
        (raw_bytes.to_vec(), expected_hex)
    };

    let validated = parse_and_validate_manifest(&manifest_bytes, expected_manifest_hex.as_deref())?;
    let config_bytes = match cas.read_verified(&validated.config_digest)? {
        Some(cached) => cached,
        None => {
            let cfg_desc = OciDescriptor {
                media_type: validated.manifest.config().media_type().to_string(),
                digest: format!("sha256:{}", validated.config_digest),
                size: validated.config_size as i64,
                urls: None,
                annotations: None,
                artifact_type: None,
            };
            let cap = validated.config_size.min(MAX_CONFIG_BYTES as u64) as usize;
            let buf = retry_on_429(|| async {
                let mut buf = Vec::with_capacity(cap);
                client.pull_blob(oci_ref, &cfg_desc, &mut buf).await?;
                Ok(buf)
            })
            .await?;
            if buf.len() != validated.config_size as usize || buf.len() > MAX_CONFIG_BYTES {
                return Err("OCI config blob size mismatch".into());
            }
            if sha256_hex(&buf) != validated.config_digest {
                return Err("OCI config blob digest mismatch".into());
            }
            cas.write_verified(&validated.config_digest, &buf)?;
            buf
        }
    };
    let bundle_manifest = validate_config_and_layers(&validated, &config_bytes)?;
    Ok(FetchedManifest {
        manifest_bytes,
        validated,
        bundle_manifest,
    })
}

/// Inspect a remote OCI bundle manifest and config without pulling any layers.
/// Verifies `protocol` compatibility and computes the incremental CAS delta.
pub async fn inspect_remote(paths: &RidePaths, spec: &str) -> Result<RemoteBundlePreview, String> {
    let parsed = parse_oci_reference(spec)?;
    let mirrors = load_mirrors(paths);
    let (target_ref, protocol) = resolve_target(&parsed, &mirrors)?;
    let auth = resolve_auth(paths, target_ref.resolve_registry());
    let client = build_client(protocol);
    let cas = BlobCas::new(paths.blob_cache());

    let fetched = fetch_and_validate_manifest(&client, &target_ref, &auth, &cas).await?;
    let mut total_layer_bytes = 0u64;
    let mut missing_layer_bytes = 0u64;
    let mut missing_layer_count = 0usize;
    for layer in &fetched.validated.layers {
        total_layer_bytes = total_layer_bytes.saturating_add(layer.size);
        if !cas.has_verified(&layer.digest_hex, Some(layer.size)) {
            missing_layer_bytes = missing_layer_bytes.saturating_add(layer.size);
            missing_layer_count += 1;
        }
    }
    Ok(RemoteBundlePreview {
        name: fetched.bundle_manifest.name.clone(),
        version: fetched.bundle_manifest.version.clone(),
        protocol: fetched.bundle_manifest.protocol.clone(),
        reference: parsed.canonical,
        digest: format!("sha256:{}", fetched.validated.manifest_digest),
        config_digest: format!("sha256:{}", fetched.validated.config_digest),
        dangerous_permissions: fetched.bundle_manifest.permissions.dangerous.clone(),
        modules: fetched
            .bundle_manifest
            .modules
            .iter()
            .map(|m| m.name.clone())
            .collect(),
        total_layer_bytes,
        missing_layer_bytes,
        layer_count: fetched.validated.layers.len(),
        missing_layer_count,
        signed: false,
    })
}

/// Pull missing layers incrementally into host CAS and stage into `bundles/.staging/<name>/`.
pub async fn pull_and_stage(
    paths: &RidePaths,
    target: ModuleTarget,
    spec: &str,
) -> Result<PulledOciBundle, String> {
    let parsed = parse_oci_reference(spec)?;
    let mirrors = load_mirrors(paths);
    let (target_ref, protocol) = resolve_target(&parsed, &mirrors)?;
    let auth = resolve_auth(paths, target_ref.resolve_registry());
    let client = build_client(protocol);
    let cas = BlobCas::new(paths.blob_cache());

    let fetched = fetch_and_validate_manifest(&client, &target_ref, &auth, &cas).await?;
    cas.write_verified(&fetched.validated.manifest_digest, &fetched.manifest_bytes)?;

    let missing: Vec<OciLayerPlan> = fetched
        .validated
        .layers
        .iter()
        .filter(|layer| !cas.has_verified(&layer.digest_hex, Some(layer.size)))
        .cloned()
        .collect();

    if !missing.is_empty() {
        let results: Vec<Result<(), String>> = stream::iter(missing)
            .map(|layer| {
                let client = &client;
                let target_ref = &target_ref;
                let cas = &cas;
                async move {
                    let desc = OciDescriptor {
                        media_type: layer.media_type.clone(),
                        digest: format!("sha256:{}", layer.digest_hex),
                        size: layer.size as i64,
                        urls: None,
                        annotations: None,
                        artifact_type: None,
                    };
                    let cap = layer.size.min(4 * 1024 * 1024) as usize;
                    let buf = retry_on_429(|| async {
                        let mut buf = Vec::with_capacity(cap);
                        client.pull_blob(target_ref, &desc, &mut buf).await?;
                        Ok(buf)
                    })
                    .await?;
                    if buf.len() as u64 != layer.size {
                        return Err(format!(
                            "layer `{}` size mismatch: expected {}, got {}",
                            layer.title,
                            layer.size,
                            buf.len()
                        ));
                    }
                    cas.write_verified(&layer.digest_hex, &buf)?;
                    Ok(())
                }
            })
            .buffer_unordered(LAYER_CONCURRENCY)
            .collect()
            .await;
        for res in results {
            res?;
        }
    }

    let staging_dir = stage_from_cas(
        paths,
        target,
        &cas,
        &fetched.validated,
        &fetched.bundle_manifest,
    )?;
    Ok(PulledOciBundle {
        reference: parsed.canonical,
        manifest_digest: format!("sha256:{}", fetched.validated.manifest_digest),
        config_digest: format!("sha256:{}", fetched.validated.config_digest),
        bundle_manifest: fetched.bundle_manifest,
        staging_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oci_spec_detection_and_parsing() {
        assert!(is_oci_spec("ghcr.io/ride/ride-std"));
        assert!(is_oci_spec("oci://localhost:5000/ride/std:v1"));
        assert!(is_oci_spec(
            "127.0.0.1:5000/bundle@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ));
        assert!(!is_oci_spec("owner/repo"));
        assert!(!is_oci_spec("https://example.com/bundle.zip"));
        assert!(!is_oci_spec("./dist/ride-std.oci.tar"));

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
