//! Remote OCI Registry v2 pull, manifest/metadata inspection, Origin Binding,
//! mirror rewriting, and CAS staging.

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
pub use super::oci_auth::{ParsedOciRef, is_oci_spec, parse_oci_reference};
use super::oci_auth::{load_mirrors, resolve_auth, resolve_target};
use super::oci_contract::{
    MAX_CONFIG_BYTES, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, OciLayerPlan, OciLayerRole,
    ValidatedOciManifest, WASM_CONFIG_MEDIA_TYPE, parse_and_validate_manifest, parse_sha256_digest,
    validate_module_package, validate_wasm_config,
};
use super::sha256_hex;
use crate::host::RidePaths;
use crate::permissions::PermissionDefinitionView;
use crate::wasm::ModuleManifest;

const LAYER_CONCURRENCY: usize = 4;
const MAX_429_RETRIES: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteModulePreview {
    pub id: String,
    pub version: String,
    pub protocol: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shells: BTreeMap<String, String>,
    pub reference: String,
    pub digest: String,
    pub config_digest: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides_channels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defines: Vec<PermissionDefinitionView>,
    pub is_meta: bool,
    pub total_layer_bytes: u64,
    pub missing_layer_bytes: u64,
    pub layer_count: usize,
    pub missing_layer_count: usize,
}

#[derive(Debug)]
pub struct PulledOciModule {
    pub reference: String,
    pub manifest_digest: String,
    pub config_digest: String,
    pub metadata_digest: String,
    pub manifest: ModuleManifest,
    pub staging_dir: PathBuf,
}

fn build_client(protocol: ClientProtocol) -> Client {
    crate::foundation::ensure_rustls_provider();
    #[cfg(target_os = "android")]
    let tls_certs_only = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(|cert| oci_client::client::Certificate {
            encoding: oci_client::client::CertificateEncoding::Der,
            data: cert.as_ref().to_vec(),
        })
        .collect();
    #[cfg(not(target_os = "android"))]
    let tls_certs_only = Vec::new();
    Client::new(ClientConfig {
        protocol,
        read_timeout: Some(Duration::from_secs(60)),
        connect_timeout: Some(Duration::from_secs(15)),
        max_concurrent_download: LAYER_CONCURRENCY,
        tls_certs_only,
        ..Default::default()
    })
}

pub(super) async fn retry_on_429<T, F, Fut>(mut op: F) -> Result<T, String>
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
                let text = err.to_string();
                let is_429 = matches!(
                    err,
                    oci_client::errors::OciDistributionError::ServerError { code: 429, .. }
                ) || text.contains("429")
                    || text.to_ascii_uppercase().contains("TOOMANYREQUESTS");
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
    metadata_digest: String,
    manifest: ModuleManifest,
}

pub(super) async fn pull_small_verified_blob(
    client: &Client,
    oci_ref: &Reference,
    cas: &BlobCas,
    media_type: &str,
    digest_hex: &str,
    size: u64,
    cap: usize,
) -> Result<Vec<u8>, String> {
    if size > cap as u64 {
        return Err(format!(
            "OCI blob `{media_type}` is {size} bytes, exceeding {cap} byte limit"
        ));
    }
    if let Some(cached) = cas.read_verified(digest_hex)? {
        return Ok(cached);
    }
    let desc = OciDescriptor {
        media_type: media_type.to_string(),
        digest: format!("sha256:{digest_hex}"),
        size: size as i64,
        urls: None,
        annotations: None,
        artifact_type: None,
    };
    let buf = retry_on_429(|| async {
        let mut buf = Vec::with_capacity(size as usize);
        client.pull_blob(oci_ref, &desc, &mut buf).await?;
        Ok(buf)
    })
    .await?;
    if buf.len() as u64 != size || buf.len() > cap {
        return Err(format!("OCI `{media_type}` blob size mismatch"));
    }
    if sha256_hex(&buf) != digest_hex {
        return Err(format!("OCI `{media_type}` blob digest mismatch"));
    }
    cas.write_verified(digest_hex, &buf)?;
    Ok(buf)
}

pub(super) async fn pull_manifest_resolving_index(
    client: &Client,
    oci_ref: &Reference,
    auth: &oci_client::secrets::RegistryAuth,
    preferred_artifact_type: &str,
) -> Result<(Vec<u8>, Option<String>), String> {
    let accepted = [OCI_MANIFEST_MEDIA_TYPE, OCI_INDEX_MEDIA_TYPE];
    let (raw_bytes, server_digest) =
        retry_on_429(|| async { client.pull_manifest_raw(oci_ref, auth, &accepted).await }).await?;
    let expected_hex = oci_ref
        .digest()
        .or(Some(server_digest.as_str()))
        .and_then(|d| parse_sha256_digest(d).ok());

    if let Ok(index) = ImageIndex::from_reader(raw_bytes.as_ref())
        && !index.manifests().is_empty()
    {
        let desc = index
            .manifests()
            .iter()
            .find(|m| {
                m.artifact_type().as_ref().map(|t| t.to_string()).as_deref()
                    == Some(preferred_artifact_type)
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
        Ok((child_bytes.to_vec(), Some(child_hex)))
    } else {
        Ok((raw_bytes.to_vec(), expected_hex))
    }
}

async fn fetch_and_validate_manifest(
    client: &Client,
    oci_ref: &Reference,
    auth: &oci_client::secrets::RegistryAuth,
    cas: &BlobCas,
    expected_origin_id: &str,
) -> Result<FetchedManifest, String> {
    let (manifest_bytes, expected_manifest_hex) =
        pull_manifest_resolving_index(client, oci_ref, auth, WASM_CONFIG_MEDIA_TYPE).await?;

    let validated = parse_and_validate_manifest(&manifest_bytes, expected_manifest_hex.as_deref())?;
    let config_bytes = pull_small_verified_blob(
        client,
        oci_ref,
        cas,
        validated.manifest.config().media_type().as_ref(),
        &validated.config_digest,
        validated.config_size,
        MAX_CONFIG_BYTES,
    )
    .await?;
    validate_wasm_config(&validated, &config_bytes)?;

    let (metadata_digest, metadata_bytes) = if let Some(meta_layer) = validated.metadata_layer() {
        let bytes = pull_small_verified_blob(
            client,
            oci_ref,
            cas,
            &meta_layer.media_type,
            &meta_layer.digest_hex,
            meta_layer.size,
            MAX_CONFIG_BYTES,
        )
        .await?;
        (format!("sha256:{}", meta_layer.digest_hex), Some(bytes))
    } else {
        (String::new(), None)
    };

    let manifest = validate_module_package(&validated, metadata_bytes.as_deref())?;
    if manifest.id != expected_origin_id {
        return Err(format!(
            "OCI origin binding mismatch: pulled from `{expected_origin_id}`, but package declares id `{}`",
            manifest.id
        ));
    }

    Ok(FetchedManifest {
        manifest_bytes,
        validated,
        metadata_digest,
        manifest,
    })
}

pub(super) struct RemoteSession {
    pub(super) parsed: ParsedOciRef,
    pub(super) target_ref: Reference,
    pub(super) auth: oci_client::secrets::RegistryAuth,
    pub(super) client: Client,
}

pub(super) fn open_remote(paths: &RidePaths, spec: &str) -> Result<RemoteSession, String> {
    let parsed = parse_oci_reference(spec)?;
    let mirrors = load_mirrors(paths);
    let (target_ref, protocol) = resolve_target(&parsed, &mirrors)?;
    let auth = resolve_auth(paths, target_ref.resolve_registry());
    let client = build_client(protocol);
    Ok(RemoteSession {
        parsed,
        target_ref,
        auth,
        client,
    })
}

async fn fetch_remote(
    paths: &RidePaths,
    spec: &str,
) -> Result<(RemoteSession, BlobCas, FetchedManifest), String> {
    let session = open_remote(paths, spec)?;
    let expected_origin = session.parsed.canonical_id();
    let cas = BlobCas::new(paths.blob_cache());
    let fetched = fetch_and_validate_manifest(
        &session.client,
        &session.target_ref,
        &session.auth,
        &cas,
        &expected_origin,
    )
    .await?;
    Ok((session, cas, fetched))
}

/// Inspect a remote OCI module package without downloading `.wasm` or `assets` layers.
pub async fn inspect_remote(
    paths: &RidePaths,
    spec: &str,
    known_defs: &[crate::permissions::PermissionDefinitionView],
) -> Result<RemoteModulePreview, String> {
    let (session, cas, fetched) = fetch_remote(paths, spec).await?;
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
    let defines = super::module_defined_permissions(&fetched.manifest);
    let mut all_defs = known_defs.to_vec();
    all_defs.extend(defines.iter().cloned());
    let blank_state =
        super::state::ModuleState::new(&fetched.manifest.id, &fetched.manifest.version);
    let permissions = super::module_pending_permissions(&fetched.manifest, &blank_state, &all_defs);
    let provides_channels = fetched.manifest.authority_patterns();
    Ok(RemoteModulePreview {
        id: fetched.manifest.id.clone(),
        version: fetched.manifest.version.clone(),
        protocol: fetched.manifest.protocol.clone(),
        shells: fetched.manifest.shells.clone(),
        reference: session.parsed.canonical,
        digest: format!("sha256:{}", fetched.validated.manifest_digest),
        config_digest: format!("sha256:{}", fetched.validated.config_digest),
        permissions,
        provides_channels,
        defines,
        is_meta: fetched.manifest.is_meta_package(),
        total_layer_bytes,
        missing_layer_bytes,
        layer_count: fetched.validated.layers.len(),
        missing_layer_count,
    })
}

#[derive(Debug)]
pub(super) struct CachedOciModule {
    pub(super) reference: String,
    pub(super) manifest_digest: String,
    pub(super) config_digest: String,
    pub(super) metadata_digest: String,
    pub(super) validated: ValidatedOciManifest,
    pub(super) manifest: ModuleManifest,
}

impl CachedOciModule {
    pub(super) fn stage(self, paths: &RidePaths) -> Result<PulledOciModule, String> {
        let cas = BlobCas::new(paths.blob_cache());
        let staging_dir = stage_from_cas(paths, &cas, &self.validated, &self.manifest)?;
        Ok(PulledOciModule {
            reference: self.reference,
            manifest_digest: self.manifest_digest,
            config_digest: self.config_digest,
            metadata_digest: self.metadata_digest,
            manifest: self.manifest,
            staging_dir,
        })
    }
}

/// Pull missing layers incrementally into content-addressed host CAS without
/// touching `modules/.staging/` (safe to run concurrently outside `ModuleLoader.lock`).
pub(super) async fn pull_to_cas(paths: &RidePaths, spec: &str) -> Result<CachedOciModule, String> {
    let (session, cas, fetched) = fetch_remote(paths, spec).await?;
    cas.write_verified(&fetched.validated.manifest_digest, &fetched.manifest_bytes)?;

    let missing: Vec<OciLayerPlan> = fetched
        .validated
        .layers
        .iter()
        .filter(|layer| {
            layer.role != OciLayerRole::ModuleMetadata
                && !cas.has_verified(&layer.digest_hex, Some(layer.size))
        })
        .cloned()
        .collect();

    if !missing.is_empty() {
        let client = &session.client;
        let target_ref = &session.target_ref;
        let cas_ref = &cas;
        let results: Vec<Result<(), String>> = stream::iter(missing)
            .map(|layer| async move {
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
                cas_ref.write_verified(&layer.digest_hex, &buf)?;
                Ok(())
            })
            .buffer_unordered(LAYER_CONCURRENCY)
            .collect()
            .await;
        for res in results {
            res?;
        }
    }

    Ok(CachedOciModule {
        reference: session.parsed.canonical,
        manifest_digest: format!("sha256:{}", fetched.validated.manifest_digest),
        config_digest: format!("sha256:{}", fetched.validated.config_digest),
        metadata_digest: fetched.metadata_digest,
        validated: fetched.validated,
        manifest: fetched.manifest,
    })
}

/// Pull missing layers incrementally into host CAS and stage into `modules/.staging/<storage_key>/`.
pub async fn pull_and_stage(paths: &RidePaths, spec: &str) -> Result<PulledOciModule, String> {
    pull_to_cas(paths, spec).await?.stage(paths)
}

/// Fetches only the verified `application/vnd.ride.module.v1+json` metadata layer
/// for `normalized_spec` over HTTP(S) (no `.wasm` or `assets` download) and writes
/// it atomically into `<home>/cache/asyncapi-oci/<sha256>.json`.
pub async fn pull_oci_manifest_metadata_to_cache(
    paths: &RidePaths,
    normalized_spec: &str,
) -> Result<PathBuf, String> {
    let (_session, cas, fetched) = fetch_remote(paths, normalized_spec).await?;
    let meta_layer = fetched.validated.metadata_layer().ok_or_else(|| {
        format!("OCI package `{normalized_spec}` has no module.json metadata layer")
    })?;
    let bytes = cas
        .read_verified(&meta_layer.digest_hex)?
        .ok_or_else(|| format!("missing verified metadata blob for `{normalized_spec}`"))?;
    let cache_dir = paths.asyncapi_oci_cache();
    std::fs::create_dir_all(&cache_dir)
        .map_err(|err| format!("create `{}`: {err}", cache_dir.display()))?;
    let dest = crate::asyncapi::bundle::oci_cache_file(&cache_dir, normalized_spec);
    let tmp = dest.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &bytes).map_err(|err| format!("write `{}`: {err}", tmp.display()))?;
    std::fs::rename(&tmp, &dest)
        .map_err(|err| format!("rename `{}` -> `{}`: {err}", tmp.display(), dest.display()))?;
    Ok(dest)
}

/// Reads the complete self-contained `module.json` metadata layer for a remote
/// `oci://<registry>/<repo>[:tag|@sha256:...]` reference, using the local
/// `<home>/cache/asyncapi-oci/` cache unless `refresh` is `true`.
pub async fn read_oci_manifest_metadata(
    paths: &RidePaths,
    raw_oci_uri: &str,
    refresh: bool,
) -> Result<(crate::wasm::ModuleManifest, String), String> {
    let normalized = crate::asyncapi::bundle::normalize_oci_spec(
        raw_oci_uri,
        crate::foundation::PROTOCOL_VERSION,
    )?;
    let cache_path =
        crate::asyncapi::bundle::oci_cache_file(&paths.asyncapi_oci_cache(), &normalized);
    let file = if !refresh && cache_path.is_file() {
        cache_path
    } else {
        pull_oci_manifest_metadata_to_cache(paths, &normalized).await?
    };
    let raw = std::fs::read_to_string(&file).map_err(|err| {
        format!(
            "failed to read cached OCI manifest `{}`: {err}",
            file.display()
        )
    })?;
    let manifest =
        crate::wasm::ModuleManifest::parse(&raw).map_err(|err| format!("module.json: {err}"))?;
    Ok((manifest, raw))
}

/// Recursively pulls and caches every `oci://` AsyncAPI `$ref` referenced by
/// `manifest_path` (including transitive `oci://` refs inside pulled metadata).
/// When `refresh` is `true`, re-fetches already-cached specs (e.g. floating `:protocol-*` tags).
pub async fn ensure_manifest_oci_refs_cached(
    paths: &RidePaths,
    manifest_path: &std::path::Path,
    refresh: bool,
) -> Result<Vec<(String, PathBuf)>, String> {
    let cache_dir = paths.asyncapi_oci_cache();
    let mut pulled = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let targets =
            crate::asyncapi::bundle::collect_oci_specs(manifest_path, Some(&cache_dir), !refresh)?;
        let next: Vec<String> = targets
            .into_iter()
            .filter(|spec| seen.insert(spec.clone()))
            .collect();
        if next.is_empty() {
            break;
        }
        for spec in next {
            let file = pull_oci_manifest_metadata_to_cache(paths, &spec).await?;
            pulled.push((spec, file));
        }
    }
    Ok(pulled)
}
