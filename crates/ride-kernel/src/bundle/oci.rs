//! Remote OCI Registry v2 pull, manifest inspection, mirror rewriting, and CAS staging.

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
    MAX_CONFIG_BYTES, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, OciLayerPlan,
    RIDE_BUNDLE_ARTIFACT_TYPE, ValidatedOciManifest, parse_and_validate_manifest,
    parse_sha256_digest, validate_config_and_layers,
};
use super::oci_verify::{load_trust_policy, verify_remote_signature};
use super::sha256_hex;
use crate::host::RidePaths;
use crate::wasm::{BundleManifest, DangerousPermission, ModuleTarget};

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

fn build_client(protocol: ClientProtocol) -> Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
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

struct RemoteSession {
    parsed: ParsedOciRef,
    target_ref: Reference,
    auth: oci_client::secrets::RegistryAuth,
    client: Client,
}

fn open_remote(paths: &RidePaths, spec: &str) -> Result<RemoteSession, String> {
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

async fn fetch_and_verify_remote(
    paths: &RidePaths,
    spec: &str,
) -> Result<(RemoteSession, BlobCas, FetchedManifest, bool), String> {
    let session = open_remote(paths, spec)?;
    let cas = BlobCas::new(paths.blob_cache());
    let policy = load_trust_policy(paths)?;
    let fetched =
        fetch_and_validate_manifest(&session.client, &session.target_ref, &session.auth, &cas)
            .await?;
    let signed = verify_remote_signature(
        &session.client,
        &session.target_ref,
        &session.auth,
        &fetched.validated.manifest_digest,
        &policy,
    )
    .await?;
    Ok((session, cas, fetched, signed))
}

/// Perform a lightweight `HEAD` manifest digest check without pulling manifest
/// bodies, configs, or layers.
pub async fn check_remote_digest(paths: &RidePaths, spec: &str) -> Result<String, String> {
    let session = open_remote(paths, spec)?;
    let digest = retry_on_429(|| async {
        session
            .client
            .fetch_manifest_digest(&session.target_ref, &session.auth)
            .await
    })
    .await?;
    let hex = parse_sha256_digest(&digest)?;
    Ok(format!("sha256:{hex}"))
}

/// Inspect a remote OCI bundle manifest and config without pulling any layers.
/// Verifies `protocol` compatibility and computes the incremental CAS delta.
pub async fn inspect_remote(paths: &RidePaths, spec: &str) -> Result<RemoteBundlePreview, String> {
    let (session, cas, fetched, signed) = fetch_and_verify_remote(paths, spec).await?;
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
        reference: session.parsed.canonical,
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
        signed,
    })
}

/// Pull missing layers incrementally into host CAS and stage into `bundles/.staging/<name>/`.
pub async fn pull_and_stage(
    paths: &RidePaths,
    target: ModuleTarget,
    spec: &str,
) -> Result<PulledOciBundle, String> {
    let (session, cas, fetched, _signed) = fetch_and_verify_remote(paths, spec).await?;
    cas.write_verified(&fetched.validated.manifest_digest, &fetched.manifest_bytes)?;

    let missing: Vec<OciLayerPlan> = fetched
        .validated
        .layers
        .iter()
        .filter(|layer| !cas.has_verified(&layer.digest_hex, Some(layer.size)))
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

    let staging_dir = stage_from_cas(
        paths,
        target,
        &cas,
        &fetched.validated,
        &fetched.bundle_manifest,
    )?;
    Ok(PulledOciBundle {
        reference: session.parsed.canonical,
        manifest_digest: format!("sha256:{}", fetched.validated.manifest_digest),
        config_digest: format!("sha256:{}", fetched.validated.config_digest),
        bundle_manifest: fetched.bundle_manifest,
        staging_dir,
    })
}
