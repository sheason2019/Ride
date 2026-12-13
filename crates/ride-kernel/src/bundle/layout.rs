//! Local OCI Image Layout (`<dir>/oci-layout` + `index.json` + `blobs/sha256/*`
//! or single-file `.oci.tar`) reading, verification, and staging.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use oci_spec::image::{ImageIndex, OciLayout};
use tar::{Archive, EntryType};

use super::archive::{self, MAX_BUNDLE_ARTIFACT_BYTES};
use super::cas::{BlobCas, OciAssetIndex, OciBlobRef};
use super::oci_contract::{
    MAX_OCI_MANIFEST_BYTES, MAX_UI_ARCHIVE_ENTRIES, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE,
    OciLayerRole, RIDE_BUNDLE_ARTIFACT_TYPE, ValidatedOciManifest, parse_and_validate_manifest,
    parse_sha256_digest, unpack_ui_tar_gz, validate_config_and_layers,
};
use super::{BundleDirs, sha256_hex};
use crate::host::RidePaths;
use crate::wasm::{BundleManifest, ModuleTarget};

#[derive(Debug)]
pub struct VerifiedOciPackage {
    pub manifest_digest: String,
    pub config_digest: String,
    pub bundle_manifest: BundleManifest,
    pub validated: ValidatedOciManifest,
    pub blobs: BTreeMap<String, Vec<u8>>,
}

/// Returns `true` if `path` is a local OCI Image Layout directory or `.oci.tar` archive.
pub fn is_oci_layout_path(path: &Path) -> bool {
    if path.is_dir() {
        return path.join("oci-layout").is_file() && path.join("index.json").is_file();
    }
    is_oci_tar_path(path)
}

/// Returns `true` if `path` is a `.oci.tar` / `.oci.tar.gz` file.
pub fn is_oci_tar_path(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.ends_with(".oci.tar") || name.ends_with(".oci.tar.gz"))
}

pub fn load_oci_layout(path: &Path) -> Result<VerifiedOciPackage, String> {
    let store = if path.is_dir() {
        read_layout_dir(path)?
    } else if path.is_file() {
        read_layout_tar(path)?
    } else {
        return Err(format!(
            "OCI layout path `{}` does not exist",
            path.display()
        ));
    };
    verify_layout_store(store)
}

/// Load and verify an OCI layout carried as tar / tar.gz bytes, the shape a
/// bytes install hands over. A zip is refused by name rather than leaving the
/// tar reader to guess.
pub fn load_oci_tar_bytes(bytes: &[u8]) -> Result<VerifiedOciPackage, String> {
    if bytes.starts_with(b"PK") {
        return Err(
            "expected an OCI tar archive (.oci.tar / .oci.tar.gz), got a zip archive".into(),
        );
    }
    verify_layout_store(read_layout_tar_bytes(bytes)?)
}

fn verify_layout_store(store: BTreeMap<String, Vec<u8>>) -> Result<VerifiedOciPackage, String> {
    let layout_raw = store
        .get("oci-layout")
        .ok_or_else(|| "OCI layout missing `oci-layout` marker file".to_string())?;
    let layout = OciLayout::from_reader(layout_raw.as_slice())
        .map_err(|err| format!("invalid `oci-layout`: {err}"))?;
    if layout.image_layout_version() != "1.0.0" {
        return Err(format!(
            "unsupported imageLayoutVersion `{}`, expected `1.0.0`",
            layout.image_layout_version()
        ));
    }

    let index_raw = store
        .get("index.json")
        .ok_or_else(|| "OCI layout missing `index.json`".to_string())?;
    let (manifest_digest_hex, manifest_bytes) = resolve_manifest_from_store(&store, index_raw)?;
    let validated = parse_and_validate_manifest(&manifest_bytes, Some(&manifest_digest_hex))?;

    let config_key = format!("blobs/sha256/{}", validated.config_digest);
    let config_bytes = store
        .get(&config_key)
        .ok_or_else(|| format!("OCI layout missing config blob `{config_key}`"))?;
    let bundle_manifest = validate_config_and_layers(&validated, config_bytes)?;

    let mut blobs = BTreeMap::new();
    blobs.insert(validated.manifest_digest.clone(), manifest_bytes);
    blobs.insert(validated.config_digest.clone(), config_bytes.clone());
    for layer in &validated.layers {
        let key = format!("blobs/sha256/{}", layer.digest_hex);
        let bytes = store
            .get(&key)
            .ok_or_else(|| format!("OCI layout missing layer `{}` (`{key}`)", layer.title))?;
        if bytes.len() as u64 != layer.size {
            return Err(format!(
                "layer `{}` size mismatch: expected {}, got {}",
                layer.title,
                layer.size,
                bytes.len()
            ));
        }
        let actual_hex = sha256_hex(bytes);
        if actual_hex != layer.digest_hex {
            return Err(format!(
                "layer `{}` digest mismatch: expected sha256:{}, got sha256:{actual_hex}",
                layer.title, layer.digest_hex
            ));
        }
        blobs.insert(layer.digest_hex.clone(), bytes.clone());
    }

    Ok(VerifiedOciPackage {
        manifest_digest: format!("sha256:{}", validated.manifest_digest),
        config_digest: format!("sha256:{}", validated.config_digest),
        bundle_manifest,
        validated,
        blobs,
    })
}

fn resolve_manifest_from_store(
    store: &BTreeMap<String, Vec<u8>>,
    index_bytes: &[u8],
) -> Result<(String, Vec<u8>), String> {
    if index_bytes.len() > MAX_OCI_MANIFEST_BYTES {
        return Err("OCI index.json exceeds size cap".into());
    }
    let index = ImageIndex::from_reader(index_bytes)
        .map_err(|err| format!("invalid OCI index.json: {err}"))?;
    let desc = select_manifest_descriptor(&index)?;
    let digest_hex = parse_sha256_digest(desc.digest().as_ref())?;
    let key = format!("blobs/sha256/{digest_hex}");
    let blob = store
        .get(&key)
        .ok_or_else(|| format!("OCI layout missing manifest blob `{key}`"))?
        .clone();
    if blob.len() as u64 != desc.size() {
        return Err(format!(
            "OCI manifest size mismatch: expected {}, got {}",
            desc.size(),
            blob.len()
        ));
    }
    let mt = desc.media_type().to_string();
    if mt == OCI_INDEX_MEDIA_TYPE {
        // Allow at most 1 nested index hop.
        let nested = ImageIndex::from_reader(blob.as_slice())
            .map_err(|err| format!("invalid nested OCI index: {err}"))?;
        let inner = select_manifest_descriptor(&nested)?;
        let inner_hex = parse_sha256_digest(inner.digest().as_ref())?;
        let inner_key = format!("blobs/sha256/{inner_hex}");
        let inner_blob = store
            .get(&inner_key)
            .ok_or_else(|| format!("OCI layout missing nested manifest `{inner_key}`"))?
            .clone();
        if inner_blob.len() as u64 != inner.size() {
            return Err("nested OCI manifest size mismatch".into());
        }
        return Ok((inner_hex, inner_blob));
    }
    Ok((digest_hex, blob))
}

fn select_manifest_descriptor(index: &ImageIndex) -> Result<&oci_spec::image::Descriptor, String> {
    let manifests = index.manifests();
    if manifests.is_empty() {
        return Err("OCI index.json contains no manifests".into());
    }
    if let Some(found) = manifests.iter().find(|d| {
        d.artifact_type()
            .as_ref()
            .is_some_and(|at| at.to_string() == RIDE_BUNDLE_ARTIFACT_TYPE)
    }) {
        return Ok(found);
    }
    let matching: Vec<_> = manifests
        .iter()
        .filter(|d| d.media_type().to_string() == OCI_MANIFEST_MEDIA_TYPE)
        .collect();
    if matching.len() == 1 {
        return Ok(matching[0]);
    }
    if manifests.len() == 1 {
        return Ok(&manifests[0]);
    }
    Err(
        "OCI index.json contains multiple manifests and none matches ride bundle artifactType"
            .into(),
    )
}

pub(super) fn read_layout_dir(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let canon_root = root
        .canonicalize()
        .map_err(|err| format!("{}: {err}", root.display()))?;
    let mut store = BTreeMap::new();
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    collect_dir_blobs(
        &canon_root,
        &canon_root,
        &mut store,
        &mut total_bytes,
        &mut count,
    )?;
    Ok(store)
}

fn collect_dir_blobs(
    canon_root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
    total_bytes: &mut u64,
    count: &mut usize,
) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))? {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta =
            std::fs::symlink_metadata(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "symlink `{}` not permitted in OCI layout",
                path.display()
            ));
        }
        let canon = path
            .canonicalize()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if !canon.starts_with(canon_root) {
            return Err(format!("path `{}` escapes OCI layout root", path.display()));
        }
        if meta.is_dir() {
            collect_dir_blobs(canon_root, &canon, out, total_bytes, count)?;
        } else if meta.is_file() {
            *count += 1;
            if *count > MAX_UI_ARCHIVE_ENTRIES {
                return Err("OCI layout has too many files".into());
            }
            let rel = canon
                .strip_prefix(canon_root)
                .map_err(|err| err.to_string())?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            archive::safe_relative(&rel)?;
            *total_bytes = total_bytes
                .checked_add(meta.len())
                .ok_or_else(|| "OCI layout exceeds size limit".to_string())?;
            if *total_bytes > (MAX_BUNDLE_ARTIFACT_BYTES as u64) * 2 {
                return Err("OCI layout exceeds size cap".into());
            }
            let bytes =
                std::fs::read(&canon).map_err(|err| format!("{}: {err}", path.display()))?;
            out.insert(rel, bytes);
        }
    }
    Ok(())
}

fn read_layout_tar(path: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let raw = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    read_layout_tar_bytes(&raw)
}

fn read_layout_tar_bytes(raw: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    if raw.len() > MAX_BUNDLE_ARTIFACT_BYTES * 2 {
        return Err("OCI archive exceeds maximum size".into());
    }
    if raw.starts_with(&[0x1f, 0x8b]) {
        let gz = GzDecoder::new(raw);
        read_tar_entries(gz.take((MAX_BUNDLE_ARTIFACT_BYTES as u64) * 2 + 1))
    } else {
        read_tar_entries(raw)
    }
}

fn read_tar_entries<R: Read>(reader: R) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut archive = Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|err| format!("unreadable OCI tar archive: {err}"))?;
    let mut out = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    for entry_res in entries {
        count += 1;
        if count > MAX_UI_ARCHIVE_ENTRIES {
            return Err("OCI tar holds too many entries".into());
        }
        let mut entry = entry_res.map_err(|err| format!("corrupt OCI tar entry: {err}"))?;
        let kind = entry.header().entry_type();
        if !matches!(kind, EntryType::Regular | EntryType::Directory) {
            return Err(format!("unsupported entry `{:?}` in OCI tar", kind));
        }
        let raw_path = entry
            .path()
            .map_err(|err| format!("invalid path in OCI tar: {err}"))?;
        let rel = raw_path
            .to_str()
            .ok_or_else(|| "non-utf8 path in OCI tar".to_string())?
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string();
        if rel.is_empty() || rel == "." || kind == EntryType::Directory {
            continue;
        }
        archive::safe_relative(&rel)?;
        if !seen.insert(rel.clone()) {
            return Err(format!("OCI tar repeats `{rel}`"));
        }
        total_bytes = total_bytes
            .checked_add(entry.size())
            .ok_or_else(|| "OCI tar size overflow".to_string())?;
        if total_bytes > (MAX_BUNDLE_ARTIFACT_BYTES as u64) * 2 {
            return Err("OCI tar exceeds size cap".into());
        }
        let mut buf = Vec::with_capacity(entry.size().min(1024 * 1024) as usize);
        entry
            .read_to_end(&mut buf)
            .map_err(|err| format!("reading `{rel}` from OCI tar failed: {err}"))?;
        out.insert(rel, buf);
    }
    Ok(out)
}

/// Persist verified blobs from `pkg` into host CAS and stage into `bundles/.staging/<name>/`.
pub fn stage_oci_package(
    paths: &RidePaths,
    target: ModuleTarget,
    pkg: &VerifiedOciPackage,
) -> Result<PathBuf, String> {
    let cas = BlobCas::new(paths.blob_cache());
    for (hex, bytes) in &pkg.blobs {
        cas.write_verified(hex, bytes)?;
    }
    stage_from_cas(paths, target, &cas, &pkg.validated, &pkg.bundle_manifest)
}

/// Stage a validated OCI bundle directly from host CAS into `bundles/.staging/<name>/`
/// and emit `.oci-assets.json` for zero-recompression client distribution.
pub fn stage_from_cas(
    paths: &RidePaths,
    target: ModuleTarget,
    cas: &BlobCas,
    validated: &ValidatedOciManifest,
    manifest: &BundleManifest,
) -> Result<PathBuf, String> {
    let staging = BundleDirs::staging_root(paths).join(&manifest.name);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|err| format!("{}: {err}", staging.display()))?;

    let stage_result = (|| -> Result<(), String> {
        let config_bytes = cas
            .read_verified(&validated.config_digest)?
            .ok_or_else(|| {
                format!(
                    "missing verified config blob `sha256:{}`",
                    validated.config_digest
                )
            })?;
        std::fs::write(staging.join(archive::MANIFEST), config_bytes)
            .map_err(|err| format!("{}: {err}", staging.display()))?;

        let mut asset_index = OciAssetIndex::default();
        for layer in &validated.layers {
            let blob_ref = OciBlobRef {
                sha256: layer.digest_hex.clone(),
                size: layer.size,
            };
            match layer.role {
                OciLayerRole::ModuleWasm | OciLayerRole::TuiWasm => {
                    let rel = archive::safe_relative(&layer.title)?;
                    let dst = staging.join(&rel);
                    cas.link_or_copy_to(&layer.digest_hex, &dst)?;
                    asset_index
                        .wasm_blobs
                        .insert(rel.to_string_lossy().into_owned(), blob_ref);
                }
                OciLayerRole::ModuleUi => {
                    let prefix = layer
                        .ui_prefix
                        .as_deref()
                        .ok_or_else(|| format!("missing ui prefix for `{}`", layer.title))?;
                    let bytes = cas
                        .read_verified(&layer.digest_hex)?
                        .ok_or_else(|| format!("missing verified UI layer `{}`", layer.title))?;
                    let ui_dir = staging.join(archive::safe_relative(prefix)?);
                    let expected_entry = manifest
                        .modules
                        .iter()
                        .filter_map(|m| m.ui.as_ref())
                        .find(|ui| ui.normalized_assets() == prefix)
                        .and_then(|ui| {
                            ui.normalized_entry()
                                .strip_prefix(&format!("{prefix}/"))
                                .map(str::to_string)
                        });
                    unpack_ui_tar_gz(&bytes, &ui_dir, expected_entry.as_deref())?;
                    asset_index.ui_layers.insert(prefix.to_string(), blob_ref);
                }
            }
        }
        asset_index.save(&staging)?;

        for module in manifest.modules.iter().filter(|m| m.target == target) {
            let sandbox = paths.module_sandbox(&manifest.name, &module.name);
            std::fs::create_dir_all(&sandbox)
                .map_err(|err| format!("{}: {err}", sandbox.display()))?;
        }
        Ok(())
    })();

    if let Err(err) = stage_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    Ok(staging)
}
