//! Locked OCI Image Manifest v1.1 contract, validation gates, and safe
//! `.tar.gz` UI unpacking shared by kernel installation and client caching.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use oci_spec::image::{Descriptor, ImageManifest};
use tar::{Archive, EntryType};

use super::archive::{self, MAX_BUNDLE_ARTIFACT_BYTES};
use super::{is_valid_sha256_hex, sha256_hex, valid_bundle_name};
use crate::wasm::{BundleManifest, PROTOCOL_VERSION};

pub const OCI_MANIFEST_MEDIA_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_INDEX_MEDIA_TYPE: &str = "application/vnd.oci.image.index.v1+json";
pub const RIDE_BUNDLE_ARTIFACT_TYPE: &str = "application/vnd.ride.bundle.v1";
pub const RIDE_BUNDLE_CONFIG_MEDIA_TYPE: &str = "application/vnd.ride.bundle.config.v1+json";
pub const RIDE_WASM_MEDIA_TYPE: &str = "application/wasm";
pub const RIDE_UI_LAYER_MEDIA_TYPE: &str = "application/vnd.ride.ui.v1.tar+gzip";
pub const RIDE_SIGNATURE_MEDIA_TYPE: &str = "application/vnd.ride.signature.v1+json";

pub const MAX_OCI_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;
pub const MAX_OCI_LAYERS: usize = 256;
pub const MAX_UI_ARCHIVE_ENTRIES: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OciLayerRole {
    ModuleWasm,
    TuiWasm,
    ModuleUi,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciLayerPlan {
    pub digest_hex: String,
    pub size: u64,
    pub media_type: String,
    pub title: String,
    pub role: OciLayerRole,
    pub targets: Vec<String>,
    pub modules: Vec<String>,
    pub ui_prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidatedOciManifest {
    pub manifest_digest: String,
    pub config_digest: String,
    pub config_size: u64,
    pub manifest: ImageManifest,
    pub layers: Vec<OciLayerPlan>,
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

pub fn parse_and_validate_manifest(
    manifest_bytes: &[u8],
    expected_manifest_digest_hex: Option<&str>,
) -> Result<ValidatedOciManifest, String> {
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
        if at_str != RIDE_BUNDLE_ARTIFACT_TYPE {
            return Err(format!(
                "unexpected OCI artifactType `{at_str}`, expected `{RIDE_BUNDLE_ARTIFACT_TYPE}`"
            ));
        }
    }
    let cfg = manifest.config();
    let cfg_mt = cfg.media_type().to_string();
    if cfg_mt != RIDE_BUNDLE_CONFIG_MEDIA_TYPE {
        return Err(format!(
            "unexpected OCI config mediaType `{cfg_mt}`, expected `{RIDE_BUNDLE_CONFIG_MEDIA_TYPE}`"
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
    let mut seen_titles = HashSet::new();
    let mut seen_ui_prefixes = HashSet::new();
    for desc in raw_layers {
        total_bytes = total_bytes
            .checked_add(desc.size())
            .ok_or_else(|| "OCI bundle layer sizes overflow".to_string())?;
        if total_bytes > MAX_BUNDLE_ARTIFACT_BYTES as u64 {
            return Err(format!(
                "OCI bundle total layer size exceeds {MAX_BUNDLE_ARTIFACT_BYTES} byte limit"
            ));
        }
        let plan = parse_layer_descriptor(desc)?;
        if !seen_titles.insert(plan.title.clone()) {
            return Err(format!("OCI manifest repeats layer title `{}`", plan.title));
        }
        if let Some(prefix) = &plan.ui_prefix
            && !seen_ui_prefixes.insert(prefix.clone())
        {
            return Err(format!("OCI manifest repeats UI prefix `{prefix}`"));
        }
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
    let annotations = desc
        .annotations()
        .as_ref()
        .ok_or_else(|| format!("layer sha256:{digest_hex} missing annotations"))?;
    let title = req_annotation(annotations, "org.opencontainers.image.title", &digest_hex)?;
    archive::safe_relative(&title)?;
    let role_raw = req_annotation(annotations, "dev.ride.role", &digest_hex)?;
    let role = match role_raw.as_str() {
        "module-wasm" => OciLayerRole::ModuleWasm,
        "tui-wasm" => OciLayerRole::TuiWasm,
        "module-ui" => OciLayerRole::ModuleUi,
        other => {
            return Err(format!(
                "layer `{title}` has unsupported dev.ride.role `{other}`"
            ));
        }
    };
    let expected_mt = match role {
        OciLayerRole::ModuleWasm | OciLayerRole::TuiWasm => RIDE_WASM_MEDIA_TYPE,
        OciLayerRole::ModuleUi => RIDE_UI_LAYER_MEDIA_TYPE,
    };
    if media_type != expected_mt {
        return Err(format!(
            "layer `{title}` has mediaType `{media_type}`, expected `{expected_mt}`"
        ));
    }
    let targets = split_csv(req_annotation(
        annotations,
        "dev.ride.targets",
        &digest_hex,
    )?);
    let modules = split_csv(req_annotation(
        annotations,
        "dev.ride.modules",
        &digest_hex,
    )?);
    if targets.is_empty() || modules.is_empty() {
        return Err(format!(
            "layer `{title}` must declare non-empty targets and modules"
        ));
    }
    let ui_prefix = match role {
        OciLayerRole::ModuleUi => {
            let prefix = req_annotation(annotations, "dev.ride.ui.prefix", &digest_hex)?;
            archive::safe_relative(&prefix)?;
            Some(prefix)
        }
        OciLayerRole::ModuleWasm | OciLayerRole::TuiWasm => None,
    };
    Ok(OciLayerPlan {
        digest_hex,
        size: desc.size(),
        media_type,
        title,
        role,
        targets,
        modules,
        ui_prefix,
    })
}

fn req_annotation(
    map: &HashMap<String, String>,
    key: &str,
    digest_hex: &str,
) -> Result<String, String> {
    map.get(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("layer sha256:{digest_hex} missing annotation `{key}`"))
}

fn split_csv(raw: String) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn validate_config_and_layers(
    validated: &ValidatedOciManifest,
    config_bytes: &[u8],
) -> Result<BundleManifest, String> {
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
    let raw = std::str::from_utf8(config_bytes)
        .map_err(|err| format!("bundle config is not utf-8: {err}"))?;
    let bundle_manifest = BundleManifest::parse(raw)?;
    valid_bundle_name(&bundle_manifest.name)?;
    if bundle_manifest.protocol != PROTOCOL_VERSION {
        return Err(format!(
            "bundle `{}` targets kernel protocol `{}`, expected `{PROTOCOL_VERSION}`",
            bundle_manifest.name, bundle_manifest.protocol
        ));
    }
    if bundle_manifest.modules.is_empty() {
        return Err(format!(
            "bundle `{}` declares no modules, so there is nothing to mount",
            bundle_manifest.name
        ));
    }
    if let Some(anns) = validated.manifest.annotations() {
        if let Some(ann_name) = anns.get("dev.ride.bundle.name")
            && ann_name != &bundle_manifest.name
        {
            return Err(format!(
                "manifest annotation dev.ride.bundle.name `{ann_name}` disagrees with config `{}`",
                bundle_manifest.name
            ));
        }
        if let Some(ann_proto) = anns.get("dev.ride.protocol")
            && ann_proto != &bundle_manifest.protocol
        {
            return Err(format!(
                "manifest annotation dev.ride.protocol `{ann_proto}` disagrees with config `{}`",
                bundle_manifest.protocol
            ));
        }
    }
    check_manifest_layer_alignment(&bundle_manifest, &validated.layers)?;
    Ok(bundle_manifest)
}

fn check_manifest_layer_alignment(
    bundle_manifest: &BundleManifest,
    layers: &[OciLayerPlan],
) -> Result<(), String> {
    let mut wasm_by_title: BTreeMap<&str, &OciLayerPlan> = BTreeMap::new();
    let mut tui_by_title: BTreeMap<&str, &OciLayerPlan> = BTreeMap::new();
    let mut ui_by_prefix: BTreeMap<&str, &OciLayerPlan> = BTreeMap::new();
    for layer in layers {
        match layer.role {
            OciLayerRole::ModuleWasm => {
                wasm_by_title.insert(&layer.title, layer);
            }
            OciLayerRole::TuiWasm => {
                tui_by_title.insert(&layer.title, layer);
            }
            OciLayerRole::ModuleUi => {
                if let Some(prefix) = layer.ui_prefix.as_deref() {
                    ui_by_prefix.insert(prefix, layer);
                }
            }
        }
    }
    let mut referenced = HashSet::new();
    for module in &bundle_manifest.modules {
        if let Some(wasm) = module.wasm.as_deref() {
            archive::safe_relative(wasm)?;
            let layer = wasm_by_title.get(wasm).ok_or_else(|| {
                format!(
                    "bundle `{}` names `{wasm}` for module `{}`, missing matching OCI wasm layer",
                    bundle_manifest.name, module.name
                )
            })?;
            referenced.insert(layer.title.as_str());
        }
        if let Some(tui) = module.tui.as_ref() {
            let wasm = tui.normalized_wasm();
            archive::safe_relative(&wasm)?;
            let layer = tui_by_title.get(wasm.as_str()).ok_or_else(|| {
                format!(
                    "bundle `{}` names tui.wasm `{wasm}` for module `{}`, missing matching OCI tui layer",
                    bundle_manifest.name, module.name
                )
            })?;
            referenced.insert(layer.title.as_str());
        }
        if let Some(ui) = module.ui.as_ref() {
            let prefix = ui.normalized_assets();
            archive::safe_relative(&prefix)?;
            archive::safe_relative(&ui.normalized_entry())?;
            let layer = ui_by_prefix.get(prefix.as_str()).ok_or_else(|| {
                format!(
                    "bundle `{}` names ui.assets `{prefix}` for module `{}`, missing matching OCI ui layer",
                    bundle_manifest.name, module.name
                )
            })?;
            referenced.insert(layer.title.as_str());
        }
    }
    for layer in layers {
        if !referenced.contains(layer.title.as_str()) {
            return Err(format!(
                "OCI manifest carries unreferenced layer `{}`",
                layer.title
            ));
        }
    }
    Ok(())
}

/// Safely unpack a `.tar.gz` UI module layer into `dst_dir` with strict size,
/// entry count, path traversal, and symlink protections.
pub fn unpack_ui_tar_gz(
    gz_bytes: &[u8],
    dst_dir: &Path,
    expected_entry_rel: Option<&str>,
) -> Result<(), String> {
    std::fs::create_dir_all(dst_dir).map_err(|err| format!("{}: {err}", dst_dir.display()))?;
    let canon_root = dst_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", dst_dir.display()))?;
    let decoder = GzDecoder::new(gz_bytes);
    let limited = decoder.take(MAX_BUNDLE_ARTIFACT_BYTES as u64 + 1);
    let mut archive = Archive::new(limited);
    let entries = archive
        .entries()
        .map_err(|err| format!("unreadable ui tar.gz archive: {err}"))?;
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    let mut seen = HashSet::new();
    for entry_res in entries {
        count += 1;
        if count > MAX_UI_ARCHIVE_ENTRIES {
            return Err(format!(
                "ui tar.gz holds more than {MAX_UI_ARCHIVE_ENTRIES} entries"
            ));
        }
        let mut entry = entry_res.map_err(|err| format!("corrupt ui tar.gz entry: {err}"))?;
        let kind = entry.header().entry_type();
        if !matches!(kind, EntryType::Regular | EntryType::Directory) {
            return Err(format!(
                "unsupported non-regular entry `{:?}` in ui tar.gz",
                kind
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|err| format!("invalid path in ui tar.gz: {err}"))?;
        let rel_str = raw_path
            .to_str()
            .ok_or_else(|| "non-utf8 path in ui tar.gz".to_string())?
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
            return Err(format!("ui tar.gz repeats `{rel_str}`"));
        }
        let size = entry.size();
        total_bytes = total_bytes
            .checked_add(size)
            .ok_or_else(|| "ui tar.gz unpacked size overflow".to_string())?;
        if total_bytes > MAX_BUNDLE_ARTIFACT_BYTES as u64 {
            return Err(format!(
                "ui tar.gz unpacks beyond {MAX_BUNDLE_ARTIFACT_BYTES} byte cap"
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
            .map_err(|err| format!("reading ui `{rel_str}` failed: {err}"))?;
        std::fs::write(&target, &buf).map_err(|err| format!("{}: {err}", target.display()))?;
        let canon_target = target
            .canonicalize()
            .map_err(|err| format!("{}: {err}", target.display()))?;
        if !canon_target.starts_with(&canon_root) {
            return Err(format!("ui entry `{rel_str}` escaped destination root"));
        }
    }
    if let Some(entry_rel) = expected_entry_rel {
        let rel = archive::safe_relative(entry_rel)?;
        if !dst_dir.join(&rel).is_file() {
            return Err(format!("ui archive missing declared entry `{entry_rel}`"));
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
    fn unpack_ui_tar_gz_rejects_symlinks_and_traversal() {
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
        let err = unpack_ui_tar_gz(&tar_buf, tmp.path(), None).unwrap_err();
        assert!(err.contains("unsupported non-regular entry"), "{err}");

        let mut tar_buf2 = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_buf2, Compression::default());
            let mut builder = Builder::new(gz);
            let data = b"hello";
            let mut hdr = tar::Header::new_ustar();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            // Force raw traversal path via GNU header bytes
            let path_bytes = b"../escape.js";
            hdr.as_mut_bytes()[..path_bytes.len()].copy_from_slice(path_bytes);
            hdr.set_cksum();
            builder.append(&hdr, &data[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err2 = unpack_ui_tar_gz(&tar_buf2, tmp.path(), None).unwrap_err();
        assert!(err2.contains("stay inside the bundle"), "{err2}");
    }
}
