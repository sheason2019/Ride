//! Pack a plain module directory (`module.json` + optional `.wasm`, optional
//! `license.json`, + optional `assets`) into a CNCF-standard Wasm OCI Image Layout
//! tar archive:
//! - Config: `application/vnd.wasm.config.v0+json`
//! - Layers: optional `application/wasm`, `application/vnd.ride.module.v1+json`,
//!   optional `application/vnd.ride.license.v1+json`, and optional
//!   `application/vnd.ride.assets.v1.tar+gzip`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::json;

use super::archive::{self, MAX_MODULE_ARTIFACT_BYTES};
use super::distribute::{pack_assets_tar_gz, read_confined_file};
use super::oci_contract::{
    MAX_CONFIG_BYTES, MAX_OCI_LAYERS, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE,
    RIDE_ASSETS_LAYER_MEDIA_TYPE, RIDE_LICENSE_MEDIA_TYPE, RIDE_MODULE_METADATA_MEDIA_TYPE,
    RIDE_WASM_MEDIA_TYPE, WASM_CONFIG_MEDIA_TYPE, WasmOciConfig, inspect_wasm_component_meta,
};
use super::{confined_source_file, sha256_hex};
use crate::wasm::ModuleManifest;

struct PackLayer {
    title: String,
    media_type: String,
    assets_prefix: Option<String>,
    bytes: Vec<u8>,
}

pub(super) fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn tar_bytes(entries: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut buf);
        for (name, bytes) in entries {
            let mut hdr = tar::Header::new_ustar();
            hdr.set_size(bytes.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_mtime(0);
            hdr.set_cksum();
            builder
                .append_data(&mut hdr, name, bytes.as_slice())
                .map_err(|err| format!("oci tar write error: {err}"))?;
        }
        builder
            .finish()
            .map_err(|err| format!("oci tar finish error: {err}"))?;
    }
    Ok(buf)
}

/// Captures `(size, mtime_ns)` for every watched file in `root`, ignoring build
/// caches (`.git`, `node_modules`, `target`, `.worktrees`, `.determinism-check`).
pub fn snapshot_watch_tree(root: &Path) -> BTreeMap<PathBuf, (u64, u128)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, u128)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(".git" | "node_modules" | "target" | ".worktrees" | ".determinism-check")
            ) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                out.insert(rel, (meta.len(), mtime));
            }
        }
    }

    let mut out = BTreeMap::new();
    if root.is_file() {
        if let Ok(meta) = std::fs::metadata(root) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            out.insert(PathBuf::from("."), (meta.len(), mtime));
        }
        return out;
    }
    walk(root, root, &mut out);
    out
}

pub fn pack_module_dir_to_oci_tar(dir: &Path) -> Result<Vec<u8>, String> {
    Ok(pack_module_dir(
        dir,
        crate::asyncapi::bundle::default_oci_cache_dir().as_deref(),
    )?
    .0)
}

pub fn pack_module_dir_to_oci_tar_with_digest(dir: &Path) -> Result<(Vec<u8>, String), String> {
    pack_module_dir(
        dir,
        crate::asyncapi::bundle::default_oci_cache_dir().as_deref(),
    )
}

pub fn pack_module_dir_to_oci_tar_with_digest_and_cache(
    dir: &Path,
    oci_cache_dir: Option<&Path>,
) -> Result<(Vec<u8>, String), String> {
    pack_module_dir(dir, oci_cache_dir)
}

pub fn pack_oci_layout_dir_to_tar(dir: &Path) -> Result<Vec<u8>, String> {
    super::layout::load_oci_layout(dir)?;
    let entries = super::layout::read_layout_dir(dir)?;
    tar_bytes(&entries)
}

pub enum LocalModulePayload {
    Path(PathBuf),
    Archive(Vec<u8>),
}

pub fn prepare_local_install(
    path: &Path,
    is_loopback: bool,
    allow_plain_dir: bool,
) -> Result<LocalModulePayload, String> {
    if !path.exists() {
        return Err(format!(
            "cannot read module package `{}`: No such file or directory",
            path.display()
        ));
    }
    let abs = path
        .canonicalize()
        .map_err(|err| format!("cannot resolve OCI path `{}`: {err}", path.display()))?;
    if abs.is_dir() && super::layout::is_oci_layout_path(&abs) {
        return if is_loopback {
            Ok(LocalModulePayload::Path(abs))
        } else {
            Ok(LocalModulePayload::Archive(pack_oci_layout_dir_to_tar(
                &abs,
            )?))
        };
    }
    if allow_plain_dir && abs.is_dir() && abs.join(archive::MANIFEST).is_file() {
        return Ok(LocalModulePayload::Archive(pack_module_dir_to_oci_tar(
            &abs,
        )?));
    }
    if super::layout::is_oci_tar_path(&abs) {
        return if is_loopback {
            Ok(LocalModulePayload::Path(abs))
        } else {
            let bytes = std::fs::read(&abs).map_err(|err| format!("{}: {err}", abs.display()))?;
            Ok(LocalModulePayload::Archive(bytes))
        };
    }
    let expected = if allow_plain_dir {
        "an OCI layout directory, a plain module directory with module.json, or a .oci.tar / .oci.tar.gz file"
    } else {
        "an OCI layout directory or a .oci.tar / .oci.tar.gz file"
    };
    Err(format!(
        "`{}` is not an OCI module package: expected {expected}",
        path.display()
    ))
}

fn pack_module_dir(dir: &Path, oci_cache_dir: Option<&Path>) -> Result<(Vec<u8>, String), String> {
    let canon_root = dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", dir.display()))?;
    if !canon_root.is_dir() {
        return Err(format!("`{}` is not a directory", dir.display()));
    }
    let manifest_path = confined_source_file(&canon_root, dir, Path::new(archive::MANIFEST))?;
    let bundled = crate::asyncapi::bundle::bundle_manifest_file(&manifest_path, oci_cache_dir)?;
    let metadata_bytes = bundled.json.into_bytes();
    if metadata_bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "bundled module.json is {} bytes, exceeding {MAX_CONFIG_BYTES} byte limit",
            metadata_bytes.len()
        ));
    }
    let raw = String::from_utf8(metadata_bytes.clone())
        .map_err(|err| format!("module.json is not utf-8: {err}"))?;
    let manifest = ModuleManifest::parse(&raw)?;

    let mut layers: Vec<PackLayer> = Vec::new();
    let mut layer_digests = Vec::new();
    let mut component_meta = None;

    if let Some(wasm) = manifest.wasm.as_deref() {
        let rel = archive::safe_relative(wasm)?;
        let bytes = read_confined_file(dir, &dir.join(&rel))?;
        component_meta = inspect_wasm_component_meta(&bytes)?;
        layer_digests.push(format!("sha256:{}", sha256_hex(&bytes)));
        layers.push(PackLayer {
            title: slash_path(&rel),
            media_type: RIDE_WASM_MEDIA_TYPE.to_string(),
            assets_prefix: None,
            bytes,
        });
    }

    layers.push(PackLayer {
        title: archive::MANIFEST.to_string(),
        media_type: RIDE_MODULE_METADATA_MEDIA_TYPE.to_string(),
        assets_prefix: None,
        bytes: metadata_bytes,
    });

    let mut declared_license: Option<String> = None;
    let license_candidate = dir.join(archive::LICENSE);
    if license_candidate.exists() {
        let license_path = confined_source_file(&canon_root, dir, Path::new(archive::LICENSE))?;
        let license_bytes = std::fs::read(&license_path)
            .map_err(|err| format!("{}: {err}", license_path.display()))?;
        if license_bytes.len() > MAX_CONFIG_BYTES {
            return Err(format!(
                "license.json is {} bytes, exceeding {MAX_CONFIG_BYTES} byte limit",
                license_bytes.len()
            ));
        }
        let parsed = crate::about::validate_license_file(&license_bytes)?;
        declared_license = parsed.license;
        layers.push(PackLayer {
            title: archive::LICENSE.to_string(),
            media_type: RIDE_LICENSE_MEDIA_TYPE.to_string(),
            assets_prefix: None,
            bytes: license_bytes,
        });
    }

    if let Some(assets) = manifest.normalized_assets() {
        let assets_rel = archive::safe_relative(&assets)?;
        let bytes = pack_assets_tar_gz(dir, &dir.join(&assets_rel))?;
        let prefix = slash_path(&assets_rel);
        layers.push(PackLayer {
            title: format!("{prefix}.tar.gz"),
            media_type: RIDE_ASSETS_LAYER_MEDIA_TYPE.to_string(),
            assets_prefix: Some(prefix),
            bytes,
        });
    }

    let wasm_config = WasmOciConfig {
        created: None,
        architecture: "wasm".to_string(),
        os: "wasip3".to_string(),
        layer_digests,
        component: component_meta,
    };
    let config_bytes = serde_json::to_vec_pretty(&wasm_config)
        .map_err(|err| format!("wasm oci config write error: {err}"))?;
    layout_entries(&manifest, declared_license.as_deref(), config_bytes, layers)
}

fn layout_entries(
    manifest: &ModuleManifest,
    declared_license: Option<&str>,
    config_bytes: Vec<u8>,
    layers: Vec<PackLayer>,
) -> Result<(Vec<u8>, String), String> {
    if layers.len() > MAX_OCI_LAYERS {
        return Err(format!(
            "module package packs to {} layers, exceeding {MAX_OCI_LAYERS} limit",
            layers.len()
        ));
    }
    let total: usize = config_bytes.len() + layers.iter().map(|l| l.bytes.len()).sum::<usize>();
    if total > MAX_MODULE_ARTIFACT_BYTES {
        return Err(format!(
            "module package packs to {total} bytes, exceeding {MAX_MODULE_ARTIFACT_BYTES} byte limit"
        ));
    }

    let config_sha = sha256_hex(&config_bytes);
    let digests: Vec<String> = layers.iter().map(|l| sha256_hex(&l.bytes)).collect();
    let layer_json: Vec<serde_json::Value> = layers
        .iter()
        .zip(&digests)
        .map(|(layer, digest)| {
            let mut annotations = json!({
                "org.opencontainers.image.title": layer.title,
            });
            if let Some(prefix) = &layer.assets_prefix {
                annotations["dev.ride.assets.prefix"] = json!(prefix);
            }
            json!({
                "mediaType": layer.media_type,
                "digest": format!("sha256:{digest}"),
                "size": layer.bytes.len(),
                "annotations": annotations,
            })
        })
        .collect();
    let mut manifest_annotations = json!({
        "org.opencontainers.image.title": manifest.id,
        "org.opencontainers.image.version": manifest.version,
    });
    if let Some(lic) = declared_license {
        manifest_annotations["org.opencontainers.image.licenses"] = json!(lic);
    }
    let manifest_json = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "config": {
            "mediaType": WASM_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{config_sha}"),
            "size": config_bytes.len(),
        },
        "layers": layer_json,
        "annotations": manifest_annotations,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest_json)
        .map_err(|err| format!("oci manifest write error: {err}"))?;
    let manifest_sha = sha256_hex(&manifest_bytes);
    let index_json = json!({
        "schemaVersion": 2,
        "mediaType": OCI_INDEX_MEDIA_TYPE,
        "manifests": [{
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
            "digest": format!("sha256:{manifest_sha}"),
            "size": manifest_bytes.len(),
            "annotations": {
                "org.opencontainers.image.ref.name": manifest.version,
                "org.opencontainers.image.title": manifest.id,
            },
        }],
    });

    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    entries.insert(
        "oci-layout".to_string(),
        br#"{"imageLayoutVersion":"1.0.0"}"#.to_vec(),
    );
    entries.insert(
        "index.json".to_string(),
        serde_json::to_vec_pretty(&index_json)
            .map_err(|err| format!("oci index write error: {err}"))?,
    );
    entries.insert(format!("blobs/sha256/{config_sha}"), config_bytes);
    entries.insert(format!("blobs/sha256/{manifest_sha}"), manifest_bytes);
    for (layer, digest) in layers.iter().zip(&digests) {
        entries.insert(format!("blobs/sha256/{digest}"), layer.bytes.clone());
    }
    Ok((tar_bytes(&entries)?, format!("sha256:{manifest_sha}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::layout::load_oci_tar_bytes;
    use crate::module::oci_contract::OciLayerRole;
    use crate::wasm::PROTOCOL_VERSION;

    fn write_module_dir(dir: &Path, manifest: serde_json::Value, files: &[(&str, &[u8])]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("module.json"), manifest.to_string()).unwrap();
        for (rel, bytes) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    fn sample_manifest() -> serde_json::Value {
        json!({
            "id": "local/hello-module",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "hello.wasm",
            "assets": "assets",
        })
    }

    #[test]
    fn wasm_plus_assets_packs_into_cncf_wasm_oci_and_verifies_deterministically() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hello-module");
        let wasm_bytes = b"\x00asm\x0d\x00\x01\x00";
        write_module_dir(
            &dir,
            sample_manifest(),
            &[
                ("hello.wasm", wasm_bytes),
                ("assets/index.html", b"<html/>"),
            ],
        );
        let tar = pack_module_dir_to_oci_tar(&dir).expect("packs");
        assert_eq!(
            pack_module_dir_to_oci_tar(&dir).expect("deterministic"),
            tar
        );

        let verified = load_oci_tar_bytes(&tar).expect("verifies");
        let wasm_config: crate::module::oci_contract::WasmOciConfig =
            serde_json::from_slice(&verified.blobs[&verified.validated.config_digest]).unwrap();
        assert_eq!(wasm_config.architecture, "wasm");
        assert_eq!(wasm_config.os, "wasip3");
        let wasm_sha = sha256_hex(wasm_bytes);
        assert_eq!(
            wasm_config.layer_digests,
            vec![format!("sha256:{wasm_sha}")]
        );
        assert_eq!(verified.validated.layers.len(), 3);
        let assets_layer = verified.validated.assets_layer().expect("assets layer");
        assert_eq!(assets_layer.assets_prefix.as_deref(), Some("assets"));
        assert_eq!(
            verified.blobs.get(&wasm_sha).map(Vec::as_slice),
            Some(wasm_bytes.as_slice())
        );
    }

    #[test]
    fn meta_package_packs_with_zero_wasm_layers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("preset");
        write_module_dir(
            &dir,
            json!({
                "id": "ghcr.io/sheason2019/ride-coding-agent",
                "version": "0.4.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [
                    { "package": "ghcr.io/sheason2019/ride-std-agent", "version": "^0.1" }
                ]
            }),
            &[],
        );
        let tar = pack_module_dir_to_oci_tar(&dir).expect("meta package packs");
        let verified = load_oci_tar_bytes(&tar).expect("meta package verifies");
        let wasm_config: crate::module::oci_contract::WasmOciConfig =
            serde_json::from_slice(&verified.blobs[&verified.validated.config_digest]).unwrap();
        assert!(verified.manifest.is_meta_package());
        assert!(wasm_config.layer_digests.is_empty());
        assert_eq!(verified.validated.layers.len(), 1);
        assert_eq!(
            verified.validated.layers[0].role,
            OciLayerRole::ModuleMetadata
        );
    }

    #[test]
    fn packing_refuses_traversal_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let err = pack_module_dir_to_oci_tar(&tmp.path().join("nope")).unwrap_err();
        assert!(err.contains("No such file"), "{err}");

        let dir = tmp.path().join("missing-wasm");
        write_module_dir(&dir, sample_manifest(), &[("assets/index.html", b"x")]);
        let err = pack_module_dir_to_oci_tar(&dir).unwrap_err();
        assert!(err.contains("hello.wasm"), "{err}");

        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside.js");
            std::fs::write(&outside, b"secret").unwrap();
            let sdir = tmp.path().join("symlink-module");
            write_module_dir(
                &sdir,
                sample_manifest(),
                &[
                    ("hello.wasm", b"\x00asm\x01\x00\x00\x00"),
                    ("assets/ok.js", b"1"),
                ],
            );
            std::os::unix::fs::symlink(&outside, sdir.join("assets/evil.js")).unwrap();
            let err = pack_module_dir_to_oci_tar(&sdir).unwrap_err();
            assert!(err.contains("symlink"), "{err}");
        }
    }

    #[test]
    fn pack_oci_layout_dir_round_trips_into_installable_tar() {
        let tmp = tempfile::tempdir().unwrap();
        let plain_dir = tmp.path().join("plain");
        write_module_dir(
            &plain_dir,
            sample_manifest(),
            &[
                ("hello.wasm", b"\x00asm\x01\x00\x00\x00"),
                ("assets/entry.js", b"export {};"),
            ],
        );
        let (initial_tar, expected_digest) =
            pack_module_dir_to_oci_tar_with_digest(&plain_dir).unwrap();
        let layout_dir = tmp.path().join("demo.oci");
        std::fs::create_dir_all(&layout_dir).unwrap();
        tar::Archive::new(initial_tar.as_slice())
            .unpack(&layout_dir)
            .unwrap();

        let tar_bytes = pack_oci_layout_dir_to_tar(&layout_dir).unwrap();
        let verified = load_oci_tar_bytes(&tar_bytes).unwrap();
        assert_eq!(verified.manifest_digest, expected_digest);
        assert_eq!(verified.manifest.id, "local/hello-module");
    }

    #[test]
    fn pack_bundles_external_relative_asyncapi_refs_into_self_contained_oci_layer() {
        let tmp = tempfile::tempdir().unwrap();
        let upstream = tmp.path().join("upstream");
        std::fs::create_dir_all(&upstream).unwrap();
        std::fs::write(
            upstream.join("module.json"),
            json!({
                "id": "local/upstream",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "wasm": "u.wasm",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "u", "version": "0.1.0" },
                    "components": {
                        "schemas": {
                            "SharedPayload": {
                                "type": "object",
                                "required": ["msg"],
                                "properties": { "msg": { "type": "string" } }
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let consumer = tmp.path().join("consumer");
        write_module_dir(
            &consumer,
            json!({
                "id": "local/consumer",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "wasm": "c.wasm",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "c", "version": "0.1.0" },
                    "channels": {
                        "rpc": {
                            "address": "consumer/rpc",
                            "messages": {
                                "req": {
                                    "payload": {
                                        "$ref": "../upstream/module.json#/asyncapi/components/schemas/SharedPayload"
                                    }
                                }
                            }
                        }
                    }
                }
            }),
            &[("c.wasm", b"\x00asm\x01\x00\x00\x00")],
        );

        let tar = pack_module_dir_to_oci_tar(&consumer).expect("packs with bundled refs");
        let verified = load_oci_tar_bytes(&tar).expect("verifies self-contained oci");
        let meta_layer = verified.validated.metadata_layer().expect("meta layer");
        let meta_val: serde_json::Value =
            serde_json::from_slice(&verified.blobs[&meta_layer.digest_hex]).unwrap();
        assert!(crate::asyncapi::bundle::find_external_ref(&meta_val["asyncapi"]).is_none());
        assert!(
            meta_val["asyncapi"]["components"]["schemas"]
                .get("SharedPayload")
                .is_some()
        );
    }

    #[test]
    fn pack_and_stage_preserves_optional_license_json_and_rejects_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("licensed");
        let lic_json = json!({
            "license": "MIT",
            "dependencies": [
                { "name": "mini-dep", "version": "1.0.0", "license": "ISC", "ecosystem": "npm" }
            ]
        })
        .to_string();
        write_module_dir(
            &mod_dir,
            sample_manifest(),
            &[
                ("hello.wasm", b"\x00asm\x01\x00\x00\x00"),
                ("assets/entry.js", b"export {};"),
                ("license.json", lic_json.as_bytes()),
            ],
        );

        let tar = pack_module_dir_to_oci_tar(&mod_dir).expect("packs with license.json");
        let verified = load_oci_tar_bytes(&tar).expect("verifies license layer");
        let lic_layer = verified.validated.license_layer().expect("license layer");
        assert_eq!(lic_layer.role, OciLayerRole::License);
        assert_eq!(lic_layer.media_type, RIDE_LICENSE_MEDIA_TYPE);

        let home = crate::host::RidePaths::new(tmp.path().join("home"));
        let staged = crate::module::layout::stage_oci_package(&home, &verified).unwrap();
        let staged_bytes = std::fs::read(staged.join(archive::LICENSE)).unwrap();
        let parsed = crate::about::parse_license_file(&staged_bytes).unwrap();
        assert_eq!(parsed.license.as_deref(), Some("MIT"));
        assert_eq!(parsed.dependencies.len(), 1);
        assert_eq!(parsed.dependencies[0].name, "mini-dep");

        let bad_dir = tmp.path().join("bad-license");
        write_module_dir(
            &bad_dir,
            sample_manifest(),
            &[
                ("hello.wasm", b"\x00asm\x01\x00\x00\x00"),
                ("assets/entry.js", b"export {};"),
                (
                    "license.json",
                    br#"{"dependencies":[{"name":"","license":"MIT"}]}"#,
                ),
            ],
        );
        assert!(pack_module_dir_to_oci_tar(&bad_dir).is_err());
    }
}
