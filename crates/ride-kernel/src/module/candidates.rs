//! OCI-native candidate module catalogs (`application/vnd.ride.candidate.v1+json`):
//! multi-source subscriptions persisted in `<home>/config.json` (`candidate_sources`),
//! content-addressed catalog blobs cached in `<home>/blobs/sha256/` with a lightweight
//! index at `<home>/candidates-cache.json`, and deterministic OCI 1.1 Artifact packing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Deref;
use std::path::Path;

use futures::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::cas::BlobCas;
use super::install::ModuleLoader;
use super::oci::{self, is_oci_spec, parse_oci_reference};
use super::oci_contract::{
    MAX_CANDIDATE_CATALOG_BYTES, OCI_EMPTY_CONFIG_MEDIA_TYPE, OCI_INDEX_MEDIA_TYPE,
    OCI_MANIFEST_MEDIA_TYPE, RIDE_CANDIDATE_MEDIA_TYPE, parse_sha256_digest,
    parse_verified_image_manifest,
};
use super::{CanonicalId, ModuleView, sha256_hex};
use crate::host::RidePaths;
use crate::shared_config::{read_disk_object, update_config_object};
use crate::wasm::PROTOCOL_VERSION;

pub const CANDIDATE_SCHEMA_VERSION: u32 = 1;
pub const CANDIDATE_CACHE_FORMAT: u32 = 1;
pub const CANDIDATE_CONFIG_SECTION: &str = "candidate_sources";
const REFRESH_CONCURRENCY: usize = 4;

fn default_true() -> bool {
    true
}

/// One module advertised by an OCI candidate catalog (`application/vnd.ride.candidate.v1+json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateModuleEntry {
    pub id: String,
    pub reference: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    pub version: String,
    pub protocol: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shells: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    /// Channel patterns this module serves as an authority (used for dependency discovery).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides_channels: Vec<String>,
}

/// OCI catalog layer document (`application/vnd.ride.candidate.v1+json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateCatalog {
    pub schema: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub modules: Vec<CandidateModuleEntry>,
}

impl CandidateCatalog {
    /// Parse and strictly validate a candidate catalog JSON document.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut catalog: Self =
            serde_json::from_str(raw).map_err(|err| format!("invalid candidate catalog: {err}"))?;
        if catalog.schema != CANDIDATE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported candidate catalog schema {}, expected {CANDIDATE_SCHEMA_VERSION}",
                catalog.schema
            ));
        }
        catalog.name = catalog.name.trim().to_string();
        if catalog.name.is_empty() {
            return Err("candidate catalog `name` cannot be empty".into());
        }
        catalog.description = catalog.description.trim().to_string();
        catalog.updated_at = catalog
            .updated_at
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let mut seen_ids = HashSet::with_capacity(catalog.modules.len());
        for entry in &mut catalog.modules {
            let canonical_id = CanonicalId::parse(&entry.id)?.into_string();
            if !seen_ids.insert(canonical_id.clone()) {
                return Err(format!(
                    "candidate catalog repeats module id `{canonical_id}`"
                ));
            }
            if !is_oci_spec(&entry.reference) {
                return Err(format!(
                    "candidate module `{canonical_id}` has invalid OCI reference `{}`",
                    entry.reference
                ));
            }
            let parsed = parse_oci_reference(&entry.reference)?;
            if parsed.canonical_id() != canonical_id {
                return Err(format!(
                    "candidate module `{canonical_id}` origin binding mismatch: reference `{}` resolves to `{}`",
                    entry.reference,
                    parsed.canonical_id()
                ));
            }
            entry.id = canonical_id;
            entry.reference = parsed.canonical;
            entry.name = entry.name.trim().to_string();
            if entry.name.is_empty() {
                return Err(format!(
                    "candidate module `{}` has an empty `name`",
                    entry.id
                ));
            }
            entry.summary = entry.summary.trim().to_string();
            entry.version = entry.version.trim().to_string();
            if entry.version.is_empty() {
                return Err(format!(
                    "candidate module `{}` has an empty `version`",
                    entry.id
                ));
            }
            entry.protocol = entry.protocol.trim().to_string();
            crate::wasm::manifest::validate_protocol_requirement(&entry.id, &entry.protocol)?;
            crate::wasm::manifest::validate_shell_requirements(&entry.id, &mut entry.shells)?;
            entry.category = entry
                .category
                .take()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty());
            let mut dedup_tags = Vec::with_capacity(entry.tags.len());
            for tag in entry.tags.drain(..) {
                let trimmed = tag.trim().to_string();
                if !trimmed.is_empty() && !dedup_tags.contains(&trimmed) {
                    dedup_tags.push(trimmed);
                }
            }
            entry.tags = dedup_tags;
            let mut dedup_perms = Vec::with_capacity(entry.permissions.len());
            for perm in entry.permissions.drain(..) {
                let canonical = crate::identity::parse_channel_pattern(&perm)?;
                if !dedup_perms.contains(&canonical) {
                    dedup_perms.push(canonical);
                }
            }
            entry.permissions = dedup_perms;
            let mut dedup_provides = Vec::with_capacity(entry.provides_channels.len());
            for ch in entry.provides_channels.drain(..) {
                let canonical = crate::identity::parse_channel_pattern(&ch)?;
                if !dedup_provides.contains(&canonical) {
                    dedup_provides.push(canonical);
                }
            }
            entry.provides_channels = dedup_provides;
        }
        Ok(catalog)
    }
}

/// One subscribed OCI candidate catalog entry persisted in `<home>/config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateSourceConfig {
    pub reference: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CandidateCacheRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layer_digest: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fetched_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CandidateCacheFile {
    format: u32,
    #[serde(default)]
    entries: BTreeMap<String, CandidateCacheRecord>,
}

impl Default for CandidateCacheFile {
    fn default() -> Self {
        Self {
            format: CANDIDATE_CACHE_FORMAT,
            entries: BTreeMap::new(),
        }
    }
}

impl CandidateCacheFile {
    fn load(paths: &RidePaths) -> Result<Self, String> {
        let path = paths.candidates_cache_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        if stripped.trim().is_empty() {
            return Ok(Self::default());
        }
        let cache: Self = serde_json::from_str(stripped)
            .map_err(|err| format!("invalid {}: {err}", path.display()))?;
        if cache.format != CANDIDATE_CACHE_FORMAT {
            return Err(format!(
                "{}: incompatible candidates cache format {}, expected {CANDIDATE_CACHE_FORMAT}",
                path.display(),
                cache.format
            ));
        }
        Ok(cache)
    }

    fn save(&self, paths: &RidePaths) -> Result<(), String> {
        let path = paths.candidates_cache_path();
        let mut encoded = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
        encoded.push('\n');
        crate::storage::write_bytes_atomic(&path, encoded.as_bytes())
            .map_err(|err| format!("{}: {err}", path.display()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateInstallStatus {
    NotInstalled,
    Installed,
    UpdateAvailable,
    Incompatible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateSourceView {
    pub reference: String,
    pub enabled: bool,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
    pub module_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateModuleView {
    #[serde(flatten)]
    pub entry: CandidateModuleEntry,
    pub source_reference: String,
    pub source_name: String,
    pub status: CandidateInstallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
}

impl Deref for CandidateModuleView {
    type Target = CandidateModuleEntry;

    fn deref(&self) -> &Self::Target {
        &self.entry
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateCatalogSnapshot {
    pub sources: Vec<CandidateSourceView>,
    pub modules: Vec<CandidateModuleView>,
}

fn timestamp_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn normalize_source_ref(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if !is_oci_spec(trimmed) {
        return Err(format!(
            "`{raw}` is not an OCI reference (expected e.g. `ghcr.io/owner/ride-candidates`)"
        ));
    }
    Ok(parse_oci_reference(trimmed)?.canonical)
}

fn parse_and_normalize_sources(
    val: &serde_json::Value,
) -> Result<Vec<CandidateSourceConfig>, String> {
    let sources: Vec<CandidateSourceConfig> = serde_json::from_value(val.clone())
        .map_err(|err| format!("invalid `{CANDIDATE_CONFIG_SECTION}` in config.json: {err}"))?;
    let mut normalized = Vec::with_capacity(sources.len());
    let mut seen = HashSet::with_capacity(sources.len());
    for src in sources {
        let canonical = normalize_source_ref(&src.reference)?;
        if seen.insert(canonical.clone()) {
            normalized.push(CandidateSourceConfig {
                reference: canonical,
                enabled: src.enabled,
            });
        }
    }
    Ok(normalized)
}

pub fn load_candidate_sources(paths: &RidePaths) -> Result<Vec<CandidateSourceConfig>, String> {
    let map = read_disk_object(&paths.config())?;
    let Some(val) = map.get(CANDIDATE_CONFIG_SECTION) else {
        return Ok(Vec::new());
    };
    parse_and_normalize_sources(val)
}

fn mutate_candidate_sources<R>(
    paths: &RidePaths,
    mutate: impl FnOnce(&mut Vec<CandidateSourceConfig>) -> Result<(bool, R), String>,
) -> Result<R, String> {
    let path = paths.config();
    update_config_object(&path, |obj| {
        let mut sources = match obj.get(CANDIDATE_CONFIG_SECTION) {
            Some(val) => parse_and_normalize_sources(val)?,
            None => Vec::new(),
        };
        let (changed, out) = mutate(&mut sources)?;
        if changed {
            if sources.is_empty() {
                obj.remove(CANDIDATE_CONFIG_SECTION);
            } else {
                let encoded = serde_json::to_value(&sources).map_err(|err| err.to_string())?;
                obj.insert(CANDIDATE_CONFIG_SECTION.to_string(), encoded);
            }
        }
        Ok((changed, out))
    })
}

/// Mark CAS digests referenced by cached candidate catalogs so `gc_blobs` retains them.
/// Fails closed if `candidates-cache.json` is corrupt or unreadable so GC never purges live blobs.
pub(super) fn collect_cached_candidate_digests(
    paths: &RidePaths,
    kept: &mut HashSet<String>,
) -> Result<(), String> {
    let cache = CandidateCacheFile::load(paths)?;
    for record in cache.entries.values() {
        if let Some(manifest) = &record.manifest_digest {
            kept.insert(parse_sha256_digest(manifest)?);
        }
        if let Some(layer) = &record.layer_digest {
            kept.insert(parse_sha256_digest(layer)?);
        }
    }
    Ok(())
}

struct ValidatedCandidateManifest {
    manifest_digest: String,
    layer_digest: String,
    layer_size: u64,
}

fn parse_and_validate_candidate_manifest(
    manifest_bytes: &[u8],
    expected_manifest_digest_hex: Option<&str>,
) -> Result<ValidatedCandidateManifest, String> {
    let (actual_digest, manifest) = parse_verified_image_manifest(
        manifest_bytes,
        expected_manifest_digest_hex,
        RIDE_CANDIDATE_MEDIA_TYPE,
    )?;
    let cfg_mt = manifest.config().media_type().to_string();
    if cfg_mt != OCI_EMPTY_CONFIG_MEDIA_TYPE && cfg_mt != RIDE_CANDIDATE_MEDIA_TYPE {
        return Err(format!(
            "unexpected OCI candidate config mediaType `{cfg_mt}`, expected `{OCI_EMPTY_CONFIG_MEDIA_TYPE}`"
        ));
    }
    let matching_layers: Vec<_> = manifest
        .layers()
        .iter()
        .filter(|desc| desc.media_type().to_string() == RIDE_CANDIDATE_MEDIA_TYPE)
        .collect();
    if matching_layers.len() != 1 {
        return Err(format!(
            "OCI candidate manifest must contain exactly 1 `{RIDE_CANDIDATE_MEDIA_TYPE}` layer, found {}",
            matching_layers.len()
        ));
    }
    let layer = matching_layers[0];
    if layer.size() > MAX_CANDIDATE_CATALOG_BYTES as u64 {
        return Err(format!(
            "OCI candidate catalog layer is {} bytes, exceeding {MAX_CANDIDATE_CATALOG_BYTES} byte limit",
            layer.size()
        ));
    }
    let layer_digest = parse_sha256_digest(layer.digest().as_ref())?;
    Ok(ValidatedCandidateManifest {
        manifest_digest: actual_digest,
        layer_digest,
        layer_size: layer.size(),
    })
}

enum PulledCandidate {
    Unchanged {
        fetched_at: String,
    },
    Updated {
        manifest_digest: String,
        layer_digest: String,
        fetched_at: String,
        catalog: CandidateCatalog,
    },
}

async fn pull_candidate_artifact(
    paths: &RidePaths,
    canonical_ref: &str,
    cached: Option<&CandidateCacheRecord>,
) -> Result<PulledCandidate, String> {
    let session = oci::open_remote(paths, canonical_ref)?;
    let cas = BlobCas::new(paths.blob_cache());

    if let Some(rec) = cached
        && rec.last_error.is_none()
        && let Some(cached_manifest) = rec.manifest_digest.as_deref()
        && let Some(cached_layer) = rec.layer_digest.as_deref()
        && let Ok(layer_hex) = parse_sha256_digest(cached_layer)
        && cas.has_verified(&layer_hex, None)
        && let Ok(remote_digest_raw) = oci::retry_on_429(|| async {
            session
                .client
                .fetch_manifest_digest(&session.target_ref, &session.auth)
                .await
        })
        .await
        && let Ok(remote_hex) = parse_sha256_digest(&remote_digest_raw)
        && format!("sha256:{remote_hex}") == cached_manifest
    {
        return Ok(PulledCandidate::Unchanged {
            fetched_at: timestamp_now(),
        });
    }

    let (manifest_bytes, expected_manifest_hex) = oci::pull_manifest_resolving_index(
        &session.client,
        &session.target_ref,
        &session.auth,
        RIDE_CANDIDATE_MEDIA_TYPE,
    )
    .await?;

    let validated =
        parse_and_validate_candidate_manifest(&manifest_bytes, expected_manifest_hex.as_deref())?;
    let layer_bytes = oci::pull_small_verified_blob(
        &session.client,
        &session.target_ref,
        &cas,
        RIDE_CANDIDATE_MEDIA_TYPE,
        &validated.layer_digest,
        validated.layer_size,
        MAX_CANDIDATE_CATALOG_BYTES,
    )
    .await?;
    let raw_json = std::str::from_utf8(&layer_bytes)
        .map_err(|err| format!("candidate catalog blob is not utf-8: {err}"))?;
    let catalog = CandidateCatalog::parse(raw_json)?;
    cas.write_verified(&validated.manifest_digest, &manifest_bytes)?;

    Ok(PulledCandidate::Updated {
        manifest_digest: format!("sha256:{}", validated.manifest_digest),
        layer_digest: format!("sha256:{}", validated.layer_digest),
        fetched_at: timestamp_now(),
        catalog,
    })
}

/// Deterministically pack a `candidates.json` file into an OCI 1.1 Artifact tar
/// archive (`application/vnd.ride.candidate.v1+json`) ready for `oras cp`.
pub fn pack_candidate_catalog_to_oci_tar_with_digest(
    json_path: &Path,
) -> Result<(Vec<u8>, String), String> {
    let raw_bytes =
        std::fs::read(json_path).map_err(|err| format!("{}: {err}", json_path.display()))?;
    if raw_bytes.len() > MAX_CANDIDATE_CATALOG_BYTES {
        return Err(format!(
            "{} is {} bytes, exceeding {MAX_CANDIDATE_CATALOG_BYTES} byte limit",
            json_path.display(),
            raw_bytes.len()
        ));
    }
    let raw_str = std::str::from_utf8(&raw_bytes)
        .map_err(|err| format!("{}: not valid utf-8: {err}", json_path.display()))?;
    let catalog = CandidateCatalog::parse(raw_str)?;
    let layer_bytes = serde_json::to_vec_pretty(&catalog).map_err(|err| err.to_string())?;
    let layer_hex = sha256_hex(&layer_bytes);

    let empty_cfg = b"{}".to_vec();
    let empty_cfg_hex = sha256_hex(&empty_cfg);

    let manifest_json = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "artifactType": RIDE_CANDIDATE_MEDIA_TYPE,
        "config": {
            "mediaType": OCI_EMPTY_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{empty_cfg_hex}"),
            "size": empty_cfg.len(),
        },
        "layers": [{
            "mediaType": RIDE_CANDIDATE_MEDIA_TYPE,
            "digest": format!("sha256:{layer_hex}"),
            "size": layer_bytes.len(),
            "annotations": {
                "org.opencontainers.image.title": "candidates.json"
            }
        }],
        "annotations": {
            "org.opencontainers.image.title": catalog.name,
            "dev.ride.protocol": PROTOCOL_VERSION,
        }
    });
    let manifest_bytes =
        serde_json::to_vec_pretty(&manifest_json).map_err(|err| err.to_string())?;
    let manifest_hex = sha256_hex(&manifest_bytes);
    let manifest_digest = format!("sha256:{manifest_hex}");

    let index_json = json!({
        "schemaVersion": 2,
        "mediaType": OCI_INDEX_MEDIA_TYPE,
        "manifests": [{
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
            "artifactType": RIDE_CANDIDATE_MEDIA_TYPE,
            "digest": manifest_digest,
            "size": manifest_bytes.len(),
            "annotations": {
                "org.opencontainers.image.ref.name": format!("protocol-{PROTOCOL_VERSION}"),
                "dev.ride.protocol": PROTOCOL_VERSION,
            }
        }]
    });
    let index_bytes = serde_json::to_vec_pretty(&index_json).map_err(|err| err.to_string())?;

    let mut entries = BTreeMap::new();
    entries.insert(
        "oci-layout".to_string(),
        br#"{"imageLayoutVersion":"1.0.0"}"#.to_vec(),
    );
    entries.insert("index.json".to_string(), index_bytes);
    entries.insert(format!("blobs/sha256/{empty_cfg_hex}"), empty_cfg);
    entries.insert(format!("blobs/sha256/{layer_hex}"), layer_bytes);
    entries.insert(format!("blobs/sha256/{manifest_hex}"), manifest_bytes);

    let archive = super::pack::tar_bytes(&entries)?;
    Ok((archive, manifest_digest))
}

fn load_cached_catalog(
    cas: &BlobCas,
    record: &CandidateCacheRecord,
) -> Result<Option<CandidateCatalog>, String> {
    let Some(layer_digest) = record.layer_digest.as_deref() else {
        return Ok(None);
    };
    let hex = parse_sha256_digest(layer_digest)?;
    let bytes = cas.read_verified(&hex)?.ok_or_else(|| {
        format!("cached candidate catalog blob `{layer_digest}` is missing from CAS")
    })?;
    let raw = std::str::from_utf8(&bytes)
        .map_err(|err| format!("cached candidate catalog blob is not utf-8: {err}"))?;
    CandidateCatalog::parse(raw).map(Some)
}

fn compute_install_status(
    entry: &CandidateModuleEntry,
    installed: Option<&ModuleView>,
    has_own_error: bool,
) -> (CandidateInstallStatus, Option<String>) {
    let installed_version = installed.map(|b| b.version.clone());
    if !crate::identity::version_satisfies(PROTOCOL_VERSION, &entry.protocol) {
        return (CandidateInstallStatus::Incompatible, installed_version);
    }
    let Some(module) = installed else {
        return (CandidateInstallStatus::NotInstalled, None);
    };
    let is_newer = match (
        semver::Version::parse(&entry.version),
        semver::Version::parse(&module.version),
    ) {
        (Ok(cand), Ok(cur)) => cand > cur,
        _ => entry.version != module.version,
    };
    if is_newer || has_own_error {
        (CandidateInstallStatus::UpdateAvailable, installed_version)
    } else {
        (CandidateInstallStatus::Installed, installed_version)
    }
}

fn build_source_view(
    src: &CandidateSourceConfig,
    record: Option<&CandidateCacheRecord>,
    module_count: usize,
    cache_error: Option<String>,
) -> CandidateSourceView {
    match record {
        Some(rec) => CandidateSourceView {
            reference: src.reference.clone(),
            enabled: src.enabled,
            name: if rec.name.is_empty() {
                src.reference.clone()
            } else {
                rec.name.clone()
            },
            description: rec.description.clone(),
            updated_at: rec.updated_at.clone(),
            digest: rec.manifest_digest.clone(),
            fetched_at: rec.fetched_at.clone(),
            module_count,
            last_error: rec.last_error.clone().or(cache_error),
        },
        None => CandidateSourceView {
            reference: src.reference.clone(),
            enabled: src.enabled,
            name: src.reference.clone(),
            description: String::new(),
            updated_at: None,
            digest: None,
            fetched_at: None,
            module_count: 0,
            last_error: cache_error,
        },
    }
}

impl ModuleLoader {
    /// Return current subscribed candidate sources and merged candidate modules
    /// from local cache without issuing network requests.
    pub fn candidate_snapshot(&self) -> Result<CandidateCatalogSnapshot, String> {
        let sources = load_candidate_sources(&self.context.paths)?;
        let cache = CandidateCacheFile::load(&self.context.paths)?;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let installed_views = self.list_views()?;
        let installed_by_id: HashMap<&str, &ModuleView> =
            installed_views.iter().map(|b| (b.id.as_str(), b)).collect();
        let own_error_ids: HashSet<String> = self
            .scan_module_entries()
            .into_iter()
            .filter_map(|(id, res)| match res {
                Err(_) => Some(id),
                Ok(state) => {
                    let dirs = super::ModuleDirs::new(&self.context.paths, &state.id);
                    let broken_manifest = self.installed_manifest(&dirs).is_err();
                    (state.last_error.is_some() || broken_manifest).then_some(state.id)
                }
            })
            .collect();

        let mut source_views = Vec::with_capacity(sources.len());
        let mut merged_modules = Vec::new();
        let mut seen_module_ids = HashSet::new();

        for src in &sources {
            let record = cache.entries.get(&src.reference);
            let (catalog, cache_error) = match record {
                Some(rec) => match load_cached_catalog(&cas, rec) {
                    Ok(cat) => (cat, None),
                    Err(err) => (None, Some(err)),
                },
                None => (None, None),
            };
            let module_count = catalog.as_ref().map_or(0, |c| c.modules.len());
            let source_view = build_source_view(src, record, module_count, cache_error);
            if src.enabled
                && let Some(catalog) = catalog
            {
                for entry in catalog.modules {
                    if !seen_module_ids.insert(entry.id.clone()) {
                        continue;
                    }
                    let (status, installed_version) = compute_install_status(
                        &entry,
                        installed_by_id.get(entry.id.as_str()).copied(),
                        own_error_ids.contains(entry.id.as_str()),
                    );
                    merged_modules.push(CandidateModuleView {
                        entry,
                        source_reference: src.reference.clone(),
                        source_name: source_view.name.clone(),
                        status,
                        installed_version,
                    });
                }
            }
            source_views.push(source_view);
        }

        Ok(CandidateCatalogSnapshot {
            sources: source_views,
            modules: merged_modules,
        })
    }

    /// Pull & validate a remote OCI candidate catalog, then persist it as a subscribed source.
    pub async fn candidate_subscribe(
        &self,
        reference: &str,
    ) -> Result<CandidateSourceView, String> {
        let canonical = normalize_source_ref(reference)?;
        let existing = load_candidate_sources(&self.context.paths)?;
        if existing.iter().any(|s| s.reference == canonical) {
            return Err(format!(
                "candidate source `{canonical}` is already subscribed"
            ));
        }

        let pulled = pull_candidate_artifact(&self.context.paths, &canonical, None).await?;
        let (record, module_count) = match pulled {
            PulledCandidate::Updated {
                manifest_digest,
                layer_digest,
                fetched_at,
                catalog,
            } => {
                let count = catalog.modules.len();
                (
                    CandidateCacheRecord {
                        manifest_digest: Some(manifest_digest),
                        layer_digest: Some(layer_digest),
                        name: catalog.name,
                        description: catalog.description,
                        updated_at: catalog.updated_at,
                        fetched_at: Some(fetched_at),
                        last_error: None,
                    },
                    count,
                )
            }
            PulledCandidate::Unchanged { .. } => {
                return Err("unexpected unchanged state on initial subscribe".into());
            }
        };

        let _serialized = self.lock.lock().await;
        let source_cfg = CandidateSourceConfig {
            reference: canonical.clone(),
            enabled: true,
        };
        mutate_candidate_sources(&self.context.paths, |sources| {
            if sources.iter().any(|s| s.reference == canonical) {
                return Err(format!(
                    "candidate source `{canonical}` is already subscribed"
                ));
            }
            sources.push(source_cfg.clone());
            Ok((true, ()))
        })?;
        let mut cache = CandidateCacheFile::load(&self.context.paths)?;
        cache.entries.insert(canonical, record.clone());
        cache.save(&self.context.paths)?;

        Ok(build_source_view(
            &source_cfg,
            Some(&record),
            module_count,
            None,
        ))
    }

    /// Remove a subscribed OCI candidate source and drop its cache record.
    pub async fn candidate_unsubscribe(&self, reference: &str) -> Result<String, String> {
        let canonical = normalize_source_ref(reference)?;
        let _serialized = self.lock.lock().await;
        let removed = mutate_candidate_sources(&self.context.paths, |sources| {
            let before = sources.len();
            sources.retain(|s| s.reference != canonical);
            let changed = sources.len() != before;
            Ok((changed, changed))
        })?;
        if !removed {
            return Err(format!("candidate source `{canonical}` is not subscribed"));
        }
        let mut cache = CandidateCacheFile::load(&self.context.paths)?;
        if cache.entries.remove(&canonical).is_some() {
            cache.save(&self.context.paths)?;
        }
        Ok(canonical)
    }

    /// Enable or disable an existing subscribed candidate source.
    pub async fn candidate_set_enabled(
        &self,
        reference: &str,
        enabled: bool,
    ) -> Result<CandidateSourceView, String> {
        let canonical = normalize_source_ref(reference)?;
        let _serialized = self.lock.lock().await;
        let updated = mutate_candidate_sources(&self.context.paths, |sources| {
            let Some(src) = sources.iter_mut().find(|s| s.reference == canonical) else {
                return Err(format!("candidate source `{canonical}` is not subscribed"));
            };
            let changed = src.enabled != enabled;
            src.enabled = enabled;
            Ok((changed, src.clone()))
        })?;
        let cache = CandidateCacheFile::load(&self.context.paths)?;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let record = cache.entries.get(&updated.reference);
        let (module_count, cache_error) = match record {
            Some(rec) => match load_cached_catalog(&cas, rec) {
                Ok(cat) => (cat.map_or(0, |c| c.modules.len()), None),
                Err(err) => (0, Some(err)),
            },
            None => (0, None),
        };
        Ok(build_source_view(
            &updated,
            record,
            module_count,
            cache_error,
        ))
    }

    /// Refresh one subscribed source (or all enabled sources concurrently) via OCI.
    pub async fn candidate_refresh(
        &self,
        reference: Option<&str>,
    ) -> Result<CandidateCatalogSnapshot, String> {
        let sources = load_candidate_sources(&self.context.paths)?;
        let cache_before = CandidateCacheFile::load(&self.context.paths)?;
        let targets: Vec<String> = match reference.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let canonical = normalize_source_ref(raw)?;
                if !sources.iter().any(|s| s.reference == canonical) {
                    return Err(format!("candidate source `{canonical}` is not subscribed"));
                }
                vec![canonical]
            }
            None => sources
                .iter()
                .filter(|s| s.enabled)
                .map(|s| s.reference.clone())
                .collect(),
        };

        if targets.is_empty() {
            return self.candidate_snapshot();
        }

        let paths = self.context.paths.clone();
        let tasks: Vec<(String, Option<CandidateCacheRecord>)> = targets
            .into_iter()
            .map(|r| {
                let prev = cache_before.entries.get(&r).cloned();
                (r, prev)
            })
            .collect();

        let results: Vec<(String, Result<PulledCandidate, String>)> = stream::iter(tasks)
            .map(|(target_ref, prev)| {
                let paths = paths.clone();
                async move {
                    let res = pull_candidate_artifact(&paths, &target_ref, prev.as_ref()).await;
                    (target_ref, res)
                }
            })
            .buffer_unordered(REFRESH_CONCURRENCY)
            .collect()
            .await;

        let _serialized = self.lock.lock().await;
        let active_refs: HashSet<String> = load_candidate_sources(&self.context.paths)?
            .into_iter()
            .map(|s| s.reference)
            .collect();
        let mut cache = CandidateCacheFile::load(&self.context.paths)?;
        for (target_ref, res) in results {
            if !active_refs.contains(&target_ref) {
                continue;
            }
            match res {
                Ok(PulledCandidate::Unchanged { fetched_at }) => {
                    if let Some(rec) = cache.entries.get_mut(&target_ref) {
                        rec.fetched_at = Some(fetched_at);
                        rec.last_error = None;
                    }
                }
                Ok(PulledCandidate::Updated {
                    manifest_digest,
                    layer_digest,
                    fetched_at,
                    catalog,
                }) => {
                    cache.entries.insert(
                        target_ref,
                        CandidateCacheRecord {
                            manifest_digest: Some(manifest_digest),
                            layer_digest: Some(layer_digest),
                            name: catalog.name,
                            description: catalog.description,
                            updated_at: catalog.updated_at,
                            fetched_at: Some(fetched_at),
                            last_error: None,
                        },
                    );
                }
                Err(err) => {
                    let entry =
                        cache
                            .entries
                            .entry(target_ref)
                            .or_insert_with(|| CandidateCacheRecord {
                                manifest_digest: None,
                                layer_digest: None,
                                name: String::new(),
                                description: String::new(),
                                updated_at: None,
                                fetched_at: None,
                                last_error: None,
                            });
                    entry.last_error = Some(err);
                }
            }
        }
        cache.save(&self.context.paths)?;
        drop(_serialized);
        self.candidate_snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_parse_validates_schema_origin_binding_and_duplicates() {
        let valid = json!({
            "schema": 1,
            "name": "Ride Official",
            "description": "Official modules",
            "modules": [
                {
                    "id": "ghcr.io/sheason2019/ride-std",
                    "reference": "ghcr.io/sheason2019/ride-std:0.1.2",
                    "name": "Ride Standard",
                    "summary": "Core stack",
                    "version": "0.1.2",
                    "protocol": PROTOCOL_VERSION,
                    "category": "core",
                    "tags": ["chat", "chat", "official"],
                    "permissions": ["kernel/host/fs", "kernel/host/fs"]
                }
            ]
        })
        .to_string();
        let parsed = CandidateCatalog::parse(&valid).expect("valid catalog parses");
        assert_eq!(parsed.modules.len(), 1);
        assert_eq!(parsed.modules[0].tags, vec!["chat", "official"]);
        assert_eq!(
            parsed.modules[0].permissions,
            vec!["kernel/host/fs".to_string()]
        );

        let bad_schema = json!({ "schema": 2, "name": "Future", "modules": [] }).to_string();
        assert!(
            CandidateCatalog::parse(&bad_schema)
                .unwrap_err()
                .contains("schema 2")
        );

        let origin_mismatch = json!({
            "schema": 1,
            "name": "Bad Origin",
            "modules": [{
                "id": "ghcr.io/alice/good",
                "reference": "ghcr.io/evil/good:0.1.0",
                "name": "Spoofed",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION
            }]
        })
        .to_string();
        assert!(
            CandidateCatalog::parse(&origin_mismatch)
                .unwrap_err()
                .contains("origin binding mismatch")
        );

        let dup = json!({
            "schema": 1,
            "name": "Dup",
            "modules": [
                {
                    "id": "ghcr.io/alice/mod",
                    "reference": "ghcr.io/alice/mod:0.1.0",
                    "name": "A",
                    "version": "0.1.0",
                    "protocol": PROTOCOL_VERSION
                },
                {
                    "id": "ghcr.io/alice/mod",
                    "reference": "ghcr.io/alice/mod:0.2.0",
                    "name": "B",
                    "version": "0.2.0",
                    "protocol": PROTOCOL_VERSION
                }
            ]
        })
        .to_string();
        assert!(
            CandidateCatalog::parse(&dup)
                .unwrap_err()
                .contains("repeats module id")
        );
    }

    #[test]
    fn pack_candidate_catalog_produces_deterministic_valid_oci_artifact() {
        let tmp = tempfile::tempdir().unwrap();
        let json_path = tmp.path().join("candidates.json");
        std::fs::write(
            &json_path,
            json!({
                "schema": 1,
                "name": "Demo Store",
                "modules": [{
                    "id": "ghcr.io/acme/demo",
                    "reference": "ghcr.io/acme/demo:0.1.0",
                    "name": "Demo",
                    "version": "0.1.0",
                    "protocol": PROTOCOL_VERSION
                }]
            })
            .to_string(),
        )
        .unwrap();

        let (tar1, dig1) = pack_candidate_catalog_to_oci_tar_with_digest(&json_path).unwrap();
        let (tar2, dig2) = pack_candidate_catalog_to_oci_tar_with_digest(&json_path).unwrap();
        assert_eq!(tar1, tar2);
        assert_eq!(dig1, dig2);

        let mut entries = BTreeMap::new();
        for entry in tar::Archive::new(tar1.as_slice()).entries().unwrap() {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().to_string_lossy().into_owned();
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut buf).unwrap();
            entries.insert(name, buf);
        }
        let manifest_hex = dig1.strip_prefix("sha256:").unwrap();
        let manifest_bytes = &entries[&format!("blobs/sha256/{manifest_hex}")];
        let validated =
            parse_and_validate_candidate_manifest(manifest_bytes, Some(manifest_hex)).unwrap();
        let layer_bytes = &entries[&format!("blobs/sha256/{}", validated.layer_digest)];
        let catalog = CandidateCatalog::parse(std::str::from_utf8(layer_bytes).unwrap()).unwrap();
        assert_eq!(catalog.name, "Demo Store");
        assert_eq!(catalog.modules.len(), 1);
    }

    #[test]
    fn install_status_distinguishes_incompatible_update_installed_and_missing() {
        let make_entry = |version: &str, protocol: &str| CandidateModuleEntry {
            id: "ghcr.io/acme/demo".into(),
            reference: "ghcr.io/acme/demo:0.2.0".into(),
            name: "Demo".into(),
            summary: String::new(),
            version: version.into(),
            protocol: protocol.into(),
            shells: BTreeMap::new(),
            category: None,
            tags: Vec::new(),
            permissions: Vec::new(),
            provides_channels: Vec::new(),
        };
        let make_installed = |version: &str| ModuleView {
            id: "ghcr.io/acme/demo".into(),
            storage_key: "demo".into(),
            version: version.into(),
            protocol: PROTOCOL_VERSION.into(),
            shells: BTreeMap::new(),
            enabled: true,
            disabled: false,
            explicit: true,
            defined_permissions: Vec::new(),
            required_permissions: Vec::new(),
            has_wasm: true,
            has_assets: false,
            essential: false,
            order: 0,
            source: super::super::ModuleSource::Binary,
            installed_at: String::new(),
            warnings: Vec::new(),
            last_error: None,
        };

        assert_eq!(
            compute_install_status(&make_entry("0.2.0", "9.9.9"), None, false).0,
            CandidateInstallStatus::Incompatible
        );
        assert_eq!(
            compute_install_status(&make_entry("0.2.0", ">=0.1.0, <0.2.0"), None, false).0,
            CandidateInstallStatus::NotInstalled
        );
        assert_eq!(
            compute_install_status(&make_entry("0.2.0", PROTOCOL_VERSION), None, false).0,
            CandidateInstallStatus::NotInstalled
        );
        assert_eq!(
            compute_install_status(
                &make_entry("0.2.0", PROTOCOL_VERSION),
                Some(&make_installed("0.1.0")),
                false,
            )
            .0,
            CandidateInstallStatus::UpdateAvailable
        );
        assert_eq!(
            compute_install_status(
                &make_entry("0.2.0", PROTOCOL_VERSION),
                Some(&make_installed("0.2.0")),
                false,
            )
            .0,
            CandidateInstallStatus::Installed
        );
        assert_eq!(
            compute_install_status(
                &make_entry("0.1.0", PROTOCOL_VERSION),
                Some(&make_installed("0.2.0")),
                false,
            )
            .0,
            CandidateInstallStatus::Installed
        );
        let mut errored = make_installed("0.2.0");
        errored.last_error = Some("protocol mismatch".into());
        assert_eq!(
            compute_install_status(&make_entry("0.2.0", PROTOCOL_VERSION), Some(&errored), true,).0,
            CandidateInstallStatus::UpdateAvailable
        );
        // Synthetic dependency block error (has_own_error = false) keeps Installed status.
        assert_eq!(
            compute_install_status(
                &make_entry("0.2.0", PROTOCOL_VERSION),
                Some(&errored),
                false,
            )
            .0,
            CandidateInstallStatus::Installed
        );
    }

    #[test]
    fn snapshot_keeps_installed_status_when_required_dependency_is_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let cas = BlobCas::new(paths.blob_cache());

        // Install provider (disabled) and dependent app (enabled, healthy on disk).
        for (id, disabled, manifest_json) in [
            (
                "ghcr.io/acme/provider",
                true,
                json!({
                    "id": "ghcr.io/acme/provider",
                    "version": "0.2.0",
                    "protocol": PROTOCOL_VERSION,
                    "wasm": "provider.wasm",
                    "asyncapi": {
                        "asyncapi": "3.0.0",
                        "info": { "title": "provider", "version": "0.2.0" },
                        "channels": {
                            "api": { "address": "acme/provider/api" }
                        },
                        "operations": {
                            "serve": {
                                "action": "receive",
                                "channel": { "$ref": "#/channels/api" },
                                "x-mode": "request"
                            }
                        }
                    }
                }),
            ),
            (
                "ghcr.io/acme/app",
                false,
                json!({
                    "id": "ghcr.io/acme/app",
                    "version": "0.2.0",
                    "protocol": PROTOCOL_VERSION,
                    "wasm": "app.wasm",
                    "asyncapi": {
                        "asyncapi": "3.0.0",
                        "info": { "title": "app", "version": "0.2.0" },
                        "channels": {
                            "api": { "address": "acme/provider/api" }
                        },
                        "operations": {
                            "call": {
                                "action": "send",
                                "channel": { "$ref": "#/channels/api" },
                                "x-mode": "request"
                            }
                        }
                    }
                }),
            ),
        ] {
            let dirs = super::super::ModuleDirs::new(&paths, id);
            std::fs::create_dir_all(dirs.code()).unwrap();
            std::fs::write(
                dirs.code().join(super::super::archive::MANIFEST),
                serde_json::to_vec(&manifest_json).unwrap(),
            )
            .unwrap();
            let mut state = super::super::state::ModuleState::new(id, "0.2.0");
            state.disabled = disabled;
            state.save(&dirs.state()).unwrap();
        }

        let catalog = json!({
            "schema": 1,
            "name": "Acme Store",
            "modules": [{
                "id": "ghcr.io/acme/app",
                "reference": "ghcr.io/acme/app:0.2.0",
                "name": "App",
                "version": "0.2.0",
                "protocol": PROTOCOL_VERSION
            }]
        })
        .to_string();
        let layer_hex = sha256_hex(catalog.as_bytes());
        cas.write_verified(&layer_hex, catalog.as_bytes()).unwrap();
        let canonical = format!("ghcr.io/acme/store:protocol-{PROTOCOL_VERSION}");
        std::fs::write(
            paths.config(),
            json!({
                "candidate_sources": [{ "reference": canonical, "enabled": true }]
            })
            .to_string(),
        )
        .unwrap();
        let mut cache = CandidateCacheFile::default();
        cache.entries.insert(
            canonical.clone(),
            CandidateCacheRecord {
                manifest_digest: None,
                layer_digest: Some(format!("sha256:{layer_hex}")),
                name: "Acme Store".into(),
                description: String::new(),
                updated_at: None,
                fetched_at: None,
                last_error: None,
            },
        );
        cache.save(&paths).unwrap();

        let loader = ModuleLoader::new(crate::module::LoaderContext::new(
            crate::WasmRuntime::new().unwrap(),
            paths,
            crate::NodeRole::Central,
        ));
        let snap = loader.candidate_snapshot().expect("snapshot ok");
        assert_eq!(snap.modules.len(), 1);
        assert_eq!(snap.modules[0].status, CandidateInstallStatus::Installed);
    }

    #[tokio::test]
    async fn gc_fails_closed_on_corrupt_cache_and_snapshot_surfaces_missing_cas_blob() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let cas = BlobCas::new(paths.blob_cache());
        let dummy_hex = sha256_hex(b"live-blob");
        cas.write_verified(&dummy_hex, b"live-blob").unwrap();

        // Corrupt candidates-cache.json -> collect_cached_candidate_digests & gc_blobs must fail closed without deleting blobs.
        std::fs::write(paths.candidates_cache_path(), "{not-valid-json").unwrap();
        let mut kept = HashSet::new();
        assert!(collect_cached_candidate_digests(&paths, &mut kept).is_err());

        let loader = ModuleLoader::new(crate::module::LoaderContext::new(
            crate::WasmRuntime::new().unwrap(),
            paths.clone(),
            crate::NodeRole::Central,
        ));
        assert!(loader.gc_blobs().await.is_err());
        assert!(
            cas.has_verified(&dummy_hex, None),
            "fail-closed GC must not delete CAS blobs when cache file is corrupt"
        );

        // Missing cached layer blob in CAS -> candidate_snapshot surfaces error in source.last_error.
        let missing_hex = "a".repeat(64);
        let canonical = format!("ghcr.io/acme/store:protocol-{PROTOCOL_VERSION}");
        std::fs::write(
            paths.config(),
            json!({
                "candidate_sources": [{ "reference": "ghcr.io/acme/store", "enabled": true }]
            })
            .to_string(),
        )
        .unwrap();
        let mut cache = CandidateCacheFile::default();
        cache.entries.insert(
            canonical.clone(),
            CandidateCacheRecord {
                manifest_digest: Some(format!("sha256:{missing_hex}")),
                layer_digest: Some(format!("sha256:{missing_hex}")),
                name: "Acme Store".into(),
                description: String::new(),
                updated_at: None,
                fetched_at: Some("2026-12-23T00:00:00Z".into()),
                last_error: None,
            },
        );
        cache.save(&paths).unwrap();

        let snap = loader.candidate_snapshot().expect("snapshot returns");
        assert_eq!(snap.sources.len(), 1);
        assert_eq!(snap.sources[0].reference, canonical);
        assert!(
            snap.sources[0]
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("missing from CAS")),
            "expected missing CAS blob error, got: {:?}",
            snap.sources[0].last_error
        );

        // Non-canonical config.json entry ("ghcr.io/acme/store") can be toggled and unsubscribed cleanly.
        let toggled = loader
            .candidate_set_enabled(&canonical, false)
            .await
            .expect("toggle non-canonical source");
        assert!(!toggled.enabled);
        let removed = loader
            .candidate_unsubscribe(&canonical)
            .await
            .expect("unsubscribe non-canonical source");
        assert_eq!(removed, canonical);
        assert!(load_candidate_sources(&paths).unwrap().is_empty());
    }
}
