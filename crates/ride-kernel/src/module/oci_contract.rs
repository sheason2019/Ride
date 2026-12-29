//! Locked CNCF Wasm OCI Artifact (`application/vnd.wasm.config.v0+json` +
//! `application/wasm` + optional `application/vnd.ride.module.v1+json`,
//! `application/vnd.ride.license.v1+json`, & `application/vnd.ride.assets.v1.tar+gzip`)
//! validation gates and safe `.tar.gz` unpacking.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use oci_spec::image::{Descriptor, ImageManifest};
use serde::{Deserialize, Serialize};
use tar::{Archive, EntryType};
use wasmparser::{Encoding, Parser, Payload};

use super::archive::{self, MAX_MODULE_ARTIFACT_BYTES};
use super::{is_valid_sha256_hex, sha256_hex};
use crate::wasm::ModuleManifest;

pub const OCI_MANIFEST_MEDIA_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_INDEX_MEDIA_TYPE: &str = "application/vnd.oci.image.index.v1+json";
pub const OCI_EMPTY_CONFIG_MEDIA_TYPE: &str = "application/vnd.oci.empty.v1+json";
pub const WASM_CONFIG_MEDIA_TYPE: &str = "application/vnd.wasm.config.v0+json";
pub const RIDE_WASM_MEDIA_TYPE: &str = "application/wasm";
pub const RIDE_MODULE_METADATA_MEDIA_TYPE: &str = "application/vnd.ride.module.v1+json";
pub const RIDE_LICENSE_MEDIA_TYPE: &str = "application/vnd.ride.license.v1+json";
pub const RIDE_ASSETS_LAYER_MEDIA_TYPE: &str = "application/vnd.ride.assets.v1.tar+gzip";
pub const RIDE_CANDIDATE_MEDIA_TYPE: &str = "application/vnd.ride.candidate.v1+json";

pub const MAX_OCI_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;
pub const MAX_CANDIDATE_CATALOG_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_OCI_LAYERS: usize = 32;
pub const MAX_ASSETS_ARCHIVE_ENTRIES: usize = 2048;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmComponentMeta {
    #[serde(default)]
    pub exports: Vec<String>,
    #[serde(default)]
    pub imports: Vec<String>,
}

/// CNCF TAG-Runtime `application/vnd.wasm.config.v0+json` configuration blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmOciConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    pub architecture: String,
    pub os: String,
    #[serde(default)]
    pub layer_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<WasmComponentMeta>,
}

/// Extracts top-level Component Model imports and exports from a Wasm binary.
/// Returns `Ok(None)` for non-component core Wasm binaries or WAT text.
pub fn inspect_wasm_component_meta(bytes: &[u8]) -> Result<Option<WasmComponentMeta>, String> {
    if !bytes.starts_with(b"\0asm") {
        return Ok(None);
    }
    let mut depth = 0usize;
    let mut is_component = false;
    let mut exports = HashSet::new();
    let mut imports = HashSet::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|err| format!("invalid wasm binary: {err}"))?;
        match payload {
            Payload::Version {
                encoding: Encoding::Component,
                ..
            } if depth == 0 => {
                is_component = true;
            }
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => {
                depth += 1;
            }
            Payload::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Payload::ComponentExportSection(reader) if depth == 0 => {
                for export in reader {
                    let export =
                        export.map_err(|err| format!("invalid component export: {err}"))?;
                    exports.insert(export.name.name.to_string());
                }
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let import =
                        import.map_err(|err| format!("invalid component import: {err}"))?;
                    imports.insert(import.name.name.to_string());
                }
            }
            _ => {}
        }
    }
    if !is_component {
        return Ok(None);
    }
    let mut exports: Vec<String> = exports.into_iter().collect();
    exports.sort();
    let mut imports: Vec<String> = imports.into_iter().collect();
    imports.sort();
    Ok(Some(WasmComponentMeta { exports, imports }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OciLayerRole {
    Wasm,
    ModuleMetadata,
    License,
    Assets,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciLayerPlan {
    pub digest_hex: String,
    pub size: u64,
    pub media_type: String,
    pub title: String,
    pub role: OciLayerRole,
    pub assets_prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidatedOciManifest {
    pub manifest_digest: String,
    pub config_digest: String,
    pub config_size: u64,
    pub manifest: ImageManifest,
    pub layers: Vec<OciLayerPlan>,
}

impl ValidatedOciManifest {
    pub fn wasm_layer(&self) -> Option<&OciLayerPlan> {
        self.layers.iter().find(|l| l.role == OciLayerRole::Wasm)
    }

    pub fn metadata_layer(&self) -> Option<&OciLayerPlan> {
        self.layers
            .iter()
            .find(|l| l.role == OciLayerRole::ModuleMetadata)
    }

    pub fn license_layer(&self) -> Option<&OciLayerPlan> {
        self.layers.iter().find(|l| l.role == OciLayerRole::License)
    }

    pub fn assets_layer(&self) -> Option<&OciLayerPlan> {
        self.layers.iter().find(|l| l.role == OciLayerRole::Assets)
    }
}

pub fn parse_sha256_digest(raw: &str) -> Result<String, String> {
    let hex = raw
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("digest `{raw}` must use sha256:<64hex>"))?;
    if !is_valid_sha256_hex(hex) {
        return Err(format!("invalid sha256 digest `{raw}`"));
    }
    Ok(hex.to_string())
}

pub(super) fn parse_verified_image_manifest(
    manifest_bytes: &[u8],
    expected_manifest_digest_hex: Option<&str>,
    expected_artifact_type: &str,
) -> Result<(String, ImageManifest), String> {
    if manifest_bytes.len() > MAX_OCI_MANIFEST_BYTES {
        return Err(format!(
            "OCI manifest is {} bytes, exceeding {MAX_OCI_MANIFEST_BYTES} byte limit",
            manifest_bytes.len()
        ));
    }
    let actual_digest = sha256_hex(manifest_bytes);
    if let Some(expected) = expected_manifest_digest_hex {
        let expected_hex = expected.strip_prefix("sha256:").unwrap_or(expected);
        if !actual_digest.eq_ignore_ascii_case(expected_hex) {
            return Err(format!(
                "OCI manifest digest mismatch: expected sha256:{expected_hex}, got sha256:{actual_digest}"
            ));
        }
    }
    let manifest = ImageManifest::from_reader(manifest_bytes)
        .map_err(|err| format!("invalid OCI image manifest: {err}"))?;
    if manifest.schema_version() != 2 {
        return Err(format!(
            "unsupported OCI manifest schemaVersion {}, expected 2",
            manifest.schema_version()
        ));
    }
    let mt = manifest
        .media_type()
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    if mt != OCI_MANIFEST_MEDIA_TYPE {
        return Err(format!(
            "unexpected OCI manifest mediaType `{mt}`, expected `{OCI_MANIFEST_MEDIA_TYPE}`"
        ));
    }
    if let Some(at) = manifest.artifact_type().as_ref() {
        let at_str = at.to_string();
        if at_str != expected_artifact_type {
            return Err(format!(
                "unexpected OCI artifactType `{at_str}`, expected `{expected_artifact_type}`"
            ));
        }
    }
    Ok((actual_digest, manifest))
}

pub fn parse_and_validate_manifest(
    manifest_bytes: &[u8],
    expected_manifest_digest_hex: Option<&str>,
) -> Result<ValidatedOciManifest, String> {
    let (actual_digest, manifest) = parse_verified_image_manifest(
        manifest_bytes,
        expected_manifest_digest_hex,
        WASM_CONFIG_MEDIA_TYPE,
    )?;
    let cfg = manifest.config();
    let cfg_mt = cfg.media_type().to_string();
    if cfg_mt != WASM_CONFIG_MEDIA_TYPE {
        return Err(format!(
            "unexpected OCI config mediaType `{cfg_mt}`, expected `{WASM_CONFIG_MEDIA_TYPE}`"
        ));
    }
    if cfg.size() > MAX_CONFIG_BYTES as u64 {
        return Err(format!(
            "OCI config blob is {} bytes, exceeding {MAX_CONFIG_BYTES} byte limit",
            cfg.size()
        ));
    }
    let config_digest = parse_sha256_digest(cfg.digest().as_ref())?;
    let raw_layers = manifest.layers();
    if raw_layers.len() > MAX_OCI_LAYERS {
        return Err(format!(
            "OCI manifest declares {} layers, exceeding {MAX_OCI_LAYERS} limit",
            raw_layers.len()
        ));
    }
    let mut total_bytes: u64 = cfg.size();
    let mut layers = Vec::with_capacity(raw_layers.len());
    let mut seen_roles = Vec::new();
    for desc in raw_layers {
        total_bytes = total_bytes
            .checked_add(desc.size())
            .ok_or_else(|| "OCI package layer sizes overflow".to_string())?;
        if total_bytes > MAX_MODULE_ARTIFACT_BYTES as u64 {
            return Err(format!(
                "OCI package total layer size exceeds {MAX_MODULE_ARTIFACT_BYTES} byte limit"
            ));
        }
        let plan = parse_layer_descriptor(desc)?;
        if seen_roles.contains(&plan.role) {
            return Err(format!(
                "OCI manifest declares duplicate layer with mediaType `{}`",
                plan.media_type
            ));
        }
        seen_roles.push(plan.role);
        layers.push(plan);
    }
    Ok(ValidatedOciManifest {
        manifest_digest: actual_digest,
        config_digest,
        config_size: cfg.size(),
        manifest,
        layers,
    })
}

fn parse_layer_descriptor(desc: &Descriptor) -> Result<OciLayerPlan, String> {
    let digest_hex = parse_sha256_digest(desc.digest().as_ref())?;
    let media_type = desc.media_type().to_string();
    let role = match media_type.as_str() {
        RIDE_WASM_MEDIA_TYPE => OciLayerRole::Wasm,
        RIDE_MODULE_METADATA_MEDIA_TYPE => OciLayerRole::ModuleMetadata,
        RIDE_LICENSE_MEDIA_TYPE => OciLayerRole::License,
        RIDE_ASSETS_LAYER_MEDIA_TYPE => OciLayerRole::Assets,
        other => {
            return Err(format!(
                "layer sha256:{digest_hex} has unsupported mediaType `{other}`"
            ));
        }
    };
    if role == OciLayerRole::License && desc.size() > MAX_CONFIG_BYTES as u64 {
        return Err(format!(
            "OCI license layer is {} bytes, exceeding {MAX_CONFIG_BYTES} byte limit",
            desc.size()
        ));
    }
    let default_title = match role {
        OciLayerRole::Wasm => "module.wasm",
        OciLayerRole::ModuleMetadata => "module.json",
        OciLayerRole::License => archive::LICENSE,
        OciLayerRole::Assets => "assets.tar.gz",
    };
    let annotations = desc.annotations().as_ref();
    let title = annotations
        .and_then(|m| m.get("org.opencontainers.image.title"))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default_title.to_string());
    archive::safe_relative(&title)?;
    let assets_prefix = match role {
        OciLayerRole::Assets => {
            let prefix = annotations
                .and_then(|m| m.get("dev.ride.assets.prefix"))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "assets".to_string());
            archive::safe_relative(&prefix)?;
            Some(prefix)
        }
        OciLayerRole::Wasm | OciLayerRole::ModuleMetadata | OciLayerRole::License => None,
    };
    Ok(OciLayerPlan {
        digest_hex,
        size: desc.size(),
        media_type,
        title,
        role,
        assets_prefix,
    })
}

pub fn validate_wasm_config(
    validated: &ValidatedOciManifest,
    config_bytes: &[u8],
) -> Result<WasmOciConfig, String> {
    if config_bytes.len() as u64 != validated.config_size {
        return Err(format!(
            "config size mismatch: expected {}, got {}",
            validated.config_size,
            config_bytes.len()
        ));
    }
    let actual_cfg_digest = sha256_hex(config_bytes);
    if actual_cfg_digest != validated.config_digest {
        return Err(format!(
            "config digest mismatch: expected sha256:{}, got sha256:{actual_cfg_digest}",
            validated.config_digest
        ));
    }
    let config: WasmOciConfig = serde_json::from_slice(config_bytes)
        .map_err(|err| format!("invalid wasm OCI config: {err}"))?;
    if config.architecture != "wasm" {
        return Err(format!(
            "unexpected wasm OCI architecture `{}`, expected `wasm`",
            config.architecture
        ));
    }
    if config.os != "wasip3" {
        return Err(format!(
            "unexpected wasm OCI os `{}`, expected `wasip3`",
            config.os
        ));
    }
    let expected_digests: Vec<String> = validated
        .wasm_layer()
        .map(|l| format!("sha256:{}", l.digest_hex))
        .into_iter()
        .collect();
    if config.layer_digests != expected_digests {
        return Err(format!(
            "wasm OCI config layerDigests {:?} disagree with manifest wasm layers {:?}",
            config.layer_digests, expected_digests
        ));
    }
    Ok(config)
}

pub fn validate_module_package(
    validated: &ValidatedOciManifest,
    metadata_bytes: Option<&[u8]>,
) -> Result<ModuleManifest, String> {
    let Some(metadata_bytes) = metadata_bytes else {
        return Err(format!(
            "OCI artifact is a standard WIT/Wasm package without Ride module metadata ({RIDE_MODULE_METADATA_MEDIA_TYPE}); it cannot be mounted as a Ride module"
        ));
    };
    let raw = std::str::from_utf8(metadata_bytes)
        .map_err(|err| format!("module metadata is not utf-8: {err}"))?;
    let manifest = ModuleManifest::parse(raw)?;
    match (manifest.wasm.as_deref(), validated.wasm_layer()) {
        (Some(_), Some(_)) | (None, None) => {}
        (Some(path), None) => {
            return Err(format!(
                "module `{}` declares `wasm: {path}`, missing `application/wasm` OCI layer",
                manifest.id
            ));
        }
        (None, Some(layer)) => {
            return Err(format!(
                "module `{}` declares no `wasm`, but OCI manifest carries layer `{}`",
                manifest.id, layer.title
            ));
        }
    }
    match (manifest.normalized_assets(), validated.assets_layer()) {
        (Some(_), Some(_)) | (None, None) => {}
        (Some(prefix), None) => {
            return Err(format!(
                "module `{}` declares `assets: {prefix}`, missing `{RIDE_ASSETS_LAYER_MEDIA_TYPE}` OCI layer",
                manifest.id
            ));
        }
        (None, Some(layer)) => {
            return Err(format!(
                "module `{}` declares no `assets`, but OCI manifest carries assets layer `{}`",
                manifest.id, layer.title
            ));
        }
    }
    Ok(manifest)
}

/// Safely unpack a `.tar.gz` module assets layer into `dst_dir` with strict
/// size, entry count, path traversal, and symlink protections.
pub fn unpack_assets_tar_gz(gz_bytes: &[u8], dst_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst_dir).map_err(|err| format!("{}: {err}", dst_dir.display()))?;
    let canon_root = dst_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", dst_dir.display()))?;
    let decoder = GzDecoder::new(gz_bytes);
    let limited = decoder.take(MAX_MODULE_ARTIFACT_BYTES as u64 + 1);
    let mut archive = Archive::new(limited);
    let entries = archive
        .entries()
        .map_err(|err| format!("unreadable assets tar.gz archive: {err}"))?;
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    let mut seen = HashSet::new();
    for entry_res in entries {
        count += 1;
        if count > MAX_ASSETS_ARCHIVE_ENTRIES {
            return Err(format!(
                "assets tar.gz holds more than {MAX_ASSETS_ARCHIVE_ENTRIES} entries"
            ));
        }
        let mut entry = entry_res.map_err(|err| format!("corrupt assets tar.gz entry: {err}"))?;
        let kind = entry.header().entry_type();
        if !matches!(kind, EntryType::Regular | EntryType::Directory) {
            return Err(format!(
                "unsupported non-regular entry `{:?}` in assets tar.gz",
                kind
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|err| format!("invalid path in assets tar.gz: {err}"))?;
        let rel_str = raw_path
            .to_str()
            .ok_or_else(|| "non-utf8 path in assets tar.gz".to_string())?
            .trim_end_matches('/')
            .to_string();
        if rel_str.is_empty() || rel_str == "." {
            continue;
        }
        let rel = archive::safe_relative(&rel_str)?;
        if kind == EntryType::Directory {
            let dir_path = dst_dir.join(&rel);
            std::fs::create_dir_all(&dir_path)
                .map_err(|err| format!("{}: {err}", dir_path.display()))?;
            continue;
        }
        if !seen.insert(rel.clone()) {
            return Err(format!("assets tar.gz repeats `{rel_str}`"));
        }
        let size = entry.size();
        total_bytes = total_bytes
            .checked_add(size)
            .ok_or_else(|| "assets tar.gz unpacked size overflow".to_string())?;
        if total_bytes > MAX_MODULE_ARTIFACT_BYTES as u64 {
            return Err(format!(
                "assets tar.gz unpacks beyond {MAX_MODULE_ARTIFACT_BYTES} byte cap"
            ));
        }
        let target = dst_dir.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        let mut buf = Vec::with_capacity(size.min(1024 * 1024) as usize);
        entry
            .read_to_end(&mut buf)
            .map_err(|err| format!("reading asset `{rel_str}` failed: {err}"))?;
        std::fs::write(&target, &buf).map_err(|err| format!("{}: {err}", target.display()))?;
        let canon_target = target
            .canonicalize()
            .map_err(|err| format!("{}: {err}", target.display()))?;
        if !canon_target.starts_with(&canon_root) {
            return Err(format!("asset entry `{rel_str}` escaped destination root"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tar::Builder;

    #[test]
    fn unpack_assets_tar_gz_rejects_symlinks_and_traversal() {
        let mut tar_buf = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_buf, Compression::default());
            let mut builder = Builder::new(gz);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(EntryType::Symlink);
            hdr.set_size(0);
            hdr.set_cksum();
            builder
                .append_link(&mut hdr, "evil_link", "/etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let tmp = tempfile::tempdir().unwrap();
        let err = unpack_assets_tar_gz(&tar_buf, tmp.path()).unwrap_err();
        assert!(err.contains("unsupported non-regular entry"), "{err}");

        let mut tar_buf2 = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_buf2, Compression::default());
            let mut builder = Builder::new(gz);
            let data = b"hello";
            let mut hdr = tar::Header::new_ustar();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            let path_bytes = b"../escape.js";
            hdr.as_mut_bytes()[..path_bytes.len()].copy_from_slice(path_bytes);
            hdr.set_cksum();
            builder.append(&hdr, &data[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err2 = unpack_assets_tar_gz(&tar_buf2, tmp.path()).unwrap_err();
        assert!(err2.contains("stay inside the module"), "{err2}");
    }

    #[test]
    fn pure_wit_artifact_without_ride_metadata_is_refused_with_clear_error() {
        let cfg_json = serde_json::json!({
            "architecture": "wasm",
            "os": "wasip3",
            "layerDigests": ["sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
            "component": { "exports": ["ride:api/provider@0.1.0"], "imports": [] }
        });
        let cfg_bytes = serde_json::to_vec(&cfg_json).unwrap();
        let manifest_json = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
            "config": {
                "mediaType": WASM_CONFIG_MEDIA_TYPE,
                "digest": format!("sha256:{}", sha256_hex(&cfg_bytes)),
                "size": cfg_bytes.len(),
            },
            "layers": [{
                "mediaType": RIDE_WASM_MEDIA_TYPE,
                "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "size": 16,
            }]
        });
        let manifest_bytes = serde_json::to_vec(&manifest_json).unwrap();
        let validated = parse_and_validate_manifest(&manifest_bytes, None).unwrap();
        validate_wasm_config(&validated, &cfg_bytes).unwrap();
        let err = validate_module_package(&validated, None).unwrap_err();
        assert!(err.contains("application/vnd.ride.module.v1+json"), "{err}");
    }

    #[test]
    fn validate_wasm_config_rejects_legacy_wasi_os() {
        for legacy in ["wasip2", "wasip1"] {
            let cfg_bytes = serde_json::to_vec(&serde_json::json!({
                "architecture": "wasm",
                "os": legacy,
                "layerDigests": [],
            }))
            .unwrap();
            let manifest_bytes = serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 2,
                "mediaType": OCI_MANIFEST_MEDIA_TYPE,
                "config": {
                    "mediaType": WASM_CONFIG_MEDIA_TYPE,
                    "digest": format!("sha256:{}", sha256_hex(&cfg_bytes)),
                    "size": cfg_bytes.len(),
                },
                "layers": []
            }))
            .unwrap();
            let validated = parse_and_validate_manifest(&manifest_bytes, None).unwrap();
            let err = validate_wasm_config(&validated, &cfg_bytes).unwrap_err();
            assert!(err.contains("expected `wasip3`"), "{legacy}: {err}");
        }
    }
}
