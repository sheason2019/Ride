//! Pack a plain bundle directory into an OCI Image Layout tar archive:
//! `bundle.json` as config blob, one `module-wasm` layer per `.wasm`, and one
//! `module-assets` `.tar.gz` layer per declared `assets` directory.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::json;

use super::archive::{self, MAX_BUNDLE_ARTIFACT_BYTES};
use super::distribute::{pack_assets_tar_gz, read_confined_file};
use super::oci_contract::{
    MAX_CONFIG_BYTES, MAX_OCI_LAYERS, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE,
    RIDE_ASSETS_LAYER_MEDIA_TYPE, RIDE_BUNDLE_ARTIFACT_TYPE, RIDE_BUNDLE_CONFIG_MEDIA_TYPE,
    RIDE_WASM_MEDIA_TYPE,
};
use super::{confined_source_file, sha256_hex, valid_bundle_name};
use crate::wasm::BundleManifest;

struct PackLayer {
    title: String,
    media_type: String,
    role: &'static str,
    modules: BTreeSet<String>,
    assets_prefix: Option<String>,
    bytes: Vec<u8>,
}

fn add_layer(layers: &mut Vec<PackLayer>, layer: PackLayer) -> Result<(), String> {
    if let Some(existing) = layers.iter_mut().find(|l| l.title == layer.title) {
        if existing.role != layer.role {
            return Err(format!(
                "layer `{}` is named as both `{}` and `{}`",
                layer.title, existing.role, layer.role
            ));
        }
        if existing.bytes != layer.bytes {
            return Err(format!(
                "bundle files for layer `{}` disagree on content",
                layer.title
            ));
        }
        existing.modules.extend(layer.modules);
        return Ok(());
    }
    layers.push(layer);
    Ok(())
}

fn csv(values: &BTreeSet<String>) -> String {
    values.iter().cloned().collect::<Vec<_>>().join(",")
}

pub(super) fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn tar_bytes(entries: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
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

pub fn pack_bundle_dir_to_oci_tar(dir: &Path) -> Result<Vec<u8>, String> {
    Ok(pack_bundle_dir(dir)?.0)
}

pub fn pack_bundle_dir_to_oci_tar_with_digest(dir: &Path) -> Result<(Vec<u8>, String), String> {
    pack_bundle_dir(dir)
}

pub fn pack_oci_layout_dir_to_tar(dir: &Path) -> Result<Vec<u8>, String> {
    super::layout::load_oci_layout(dir)?;
    let entries = super::layout::read_layout_dir(dir)?;
    tar_bytes(&entries)
}

pub enum LocalBundlePayload {
    Path(PathBuf),
    Archive(Vec<u8>),
}

pub fn prepare_local_install(
    path: &Path,
    is_loopback: bool,
    allow_plain_dir: bool,
) -> Result<LocalBundlePayload, String> {
    if !path.exists() {
        return Err(format!(
            "cannot read bundle `{}`: No such file or directory",
            path.display()
        ));
    }
    let abs = path
        .canonicalize()
        .map_err(|err| format!("cannot resolve OCI path `{}`: {err}", path.display()))?;
    if abs.is_dir() && super::layout::is_oci_layout_path(&abs) {
        return if is_loopback {
            Ok(LocalBundlePayload::Path(abs))
        } else {
            Ok(LocalBundlePayload::Archive(pack_oci_layout_dir_to_tar(
                &abs,
            )?))
        };
    }
    if allow_plain_dir && abs.is_dir() && abs.join(archive::MANIFEST).is_file() {
        return Ok(LocalBundlePayload::Archive(pack_bundle_dir_to_oci_tar(
            &abs,
        )?));
    }
    if super::layout::is_oci_tar_path(&abs) {
        return if is_loopback {
            Ok(LocalBundlePayload::Path(abs))
        } else {
            let bytes = std::fs::read(&abs).map_err(|err| format!("{}: {err}", abs.display()))?;
            Ok(LocalBundlePayload::Archive(bytes))
        };
    }
    let expected = if allow_plain_dir {
        "an OCI layout directory, a plain bundle directory with bundle.json, or a .oci.tar / .oci.tar.gz file"
    } else {
        "an OCI layout directory or a .oci.tar / .oci.tar.gz file"
    };
    Err(format!(
        "`{}` is not an OCI bundle: expected {expected}",
        path.display()
    ))
}

fn pack_bundle_dir(dir: &Path) -> Result<(Vec<u8>, String), String> {
    let canon_root = dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", dir.display()))?;
    if !canon_root.is_dir() {
        return Err(format!("`{}` is not a directory", dir.display()));
    }
    let manifest_path = confined_source_file(&canon_root, dir, Path::new(archive::MANIFEST))?;
    let config_bytes = std::fs::read(&manifest_path)
        .map_err(|err| format!("{}: {err}", manifest_path.display()))?;
    if config_bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "bundle.json is {} bytes, exceeding {MAX_CONFIG_BYTES} byte limit",
            config_bytes.len()
        ));
    }
    let raw = String::from_utf8(config_bytes.clone())
        .map_err(|err| format!("bundle.json is not utf-8: {err}"))?;
    let manifest = BundleManifest::parse(&raw)?;
    valid_bundle_name(&manifest.name)?;
    if manifest.modules.is_empty() {
        return Err(format!(
            "bundle `{}` declares no modules, so there is nothing to pack",
            manifest.name
        ));
    }

    let layers = collect_layers(&manifest, dir)?;
    layout_entries(&manifest, config_bytes, layers)
}

fn collect_layers(manifest: &BundleManifest, dir: &Path) -> Result<Vec<PackLayer>, String> {
    let mut layers: Vec<PackLayer> = Vec::new();
    for module in &manifest.modules {
        if let Some(wasm) = module.wasm.as_deref() {
            let rel = archive::safe_relative(wasm)?;
            let bytes = read_confined_file(dir, &dir.join(&rel))?;
            add_layer(
                &mut layers,
                PackLayer {
                    title: slash_path(&rel),
                    media_type: RIDE_WASM_MEDIA_TYPE.to_string(),
                    role: "module-wasm",
                    modules: BTreeSet::from([module.name.clone()]),
                    assets_prefix: None,
                    bytes,
                },
            )?;
        }
        if let Some(assets) = module.normalized_assets() {
            let assets_rel = archive::safe_relative(&assets)?;
            let bytes = pack_assets_tar_gz(dir, &dir.join(&assets_rel))?;
            let prefix = slash_path(&assets_rel);
            add_layer(
                &mut layers,
                PackLayer {
                    title: format!("{prefix}.tar.gz"),
                    media_type: RIDE_ASSETS_LAYER_MEDIA_TYPE.to_string(),
                    role: "module-assets",
                    modules: BTreeSet::from([module.name.clone()]),
                    assets_prefix: Some(prefix),
                    bytes,
                },
            )?;
        }
    }
    Ok(layers)
}

fn layout_entries(
    manifest: &BundleManifest,
    config_bytes: Vec<u8>,
    mut layers: Vec<PackLayer>,
) -> Result<(Vec<u8>, String), String> {
    if layers.len() > MAX_OCI_LAYERS {
        return Err(format!(
            "bundle packs to {} layers, exceeding {MAX_OCI_LAYERS} limit",
            layers.len()
        ));
    }
    let total: usize =
        config_bytes.len() + layers.iter().map(|layer| layer.bytes.len()).sum::<usize>();
    if total > MAX_BUNDLE_ARTIFACT_BYTES {
        return Err(format!(
            "bundle packs to {total} bytes, exceeding {MAX_BUNDLE_ARTIFACT_BYTES} byte limit"
        ));
    }
    layers.sort_by(|a, b| a.title.cmp(&b.title));

    let config_sha = sha256_hex(&config_bytes);
    let digests: Vec<String> = layers.iter().map(|l| sha256_hex(&l.bytes)).collect();
    let layer_json: Vec<serde_json::Value> = layers
        .iter()
        .zip(&digests)
        .map(|(layer, digest)| {
            let mut annotations = json!({
                "org.opencontainers.image.title": layer.title,
                "dev.ride.role": layer.role,
                "dev.ride.modules": csv(&layer.modules),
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
    let manifest_json = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "artifactType": RIDE_BUNDLE_ARTIFACT_TYPE,
        "config": {
            "mediaType": RIDE_BUNDLE_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{config_sha}"),
            "size": config_bytes.len(),
        },
        "layers": layer_json,
        "annotations": {
            "dev.ride.bundle.name": manifest.name,
            "dev.ride.protocol": manifest.protocol,
            "org.opencontainers.image.title": manifest.name,
            "org.opencontainers.image.version": manifest.version,
        },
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
                "dev.ride.bundle.name": manifest.name,
                "dev.ride.protocol": manifest.protocol,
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
    use crate::bundle::layout::load_oci_tar_bytes;
    use crate::bundle::oci_contract::OciLayerRole;
    use crate::wasm::PROTOCOL_VERSION;

    fn write_bundle(dir: &Path, manifest: serde_json::Value, files: &[(&str, &[u8])]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("bundle.json"), manifest.to_string()).unwrap();
        for (rel, bytes) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    fn sample_manifest() -> serde_json::Value {
        json!({
            "name": "hello-bundle",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "modules": [{
                "name": "hello",
                "wasm": "hello.wasm",
                "assets": "assets",
            }],
        })
    }

    #[test]
    fn wasm_plus_assets_packs_and_verifies_deterministically() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hello-bundle");
        let wasm_bytes = b"\x00asm\x01\x00\x00\x00demo";
        write_bundle(
            &dir,
            sample_manifest(),
            &[
                ("hello.wasm", wasm_bytes),
                ("assets/index.html", b"<html/>"),
            ],
        );
        let tar = pack_bundle_dir_to_oci_tar(&dir).expect("packs");
        assert_eq!(
            pack_bundle_dir_to_oci_tar(&dir).expect("deterministic"),
            tar
        );

        let verified = load_oci_tar_bytes(&tar).expect("verifies");
        assert_eq!(verified.validated.layers.len(), 2);
        let assets_layer = verified
            .validated
            .layers
            .iter()
            .find(|l| l.role == OciLayerRole::ModuleAssets)
            .expect("assets layer");
        assert_eq!(assets_layer.assets_prefix.as_deref(), Some("assets"));
        let wasm_sha = sha256_hex(wasm_bytes);
        assert_eq!(
            verified.blobs.get(&wasm_sha).map(Vec::as_slice),
            Some(wasm_bytes.as_slice())
        );
    }

    #[test]
    fn packing_refuses_traversal_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let err = pack_bundle_dir_to_oci_tar(&tmp.path().join("nope")).unwrap_err();
        assert!(err.contains("No such file"), "{err}");

        let dir = tmp.path().join("missing-wasm");
        write_bundle(&dir, sample_manifest(), &[("assets/index.html", b"x")]);
        let err = pack_bundle_dir_to_oci_tar(&dir).unwrap_err();
        assert!(err.contains("hello.wasm"), "{err}");

        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside.js");
            std::fs::write(&outside, b"secret").unwrap();
            let sdir = tmp.path().join("symlink-bundle");
            write_bundle(
                &sdir,
                sample_manifest(),
                &[
                    ("hello.wasm", b"\x00asm\x01\x00\x00\x00"),
                    ("assets/ok.js", b"1"),
                ],
            );
            std::os::unix::fs::symlink(&outside, sdir.join("assets/evil.js")).unwrap();
            let err = pack_bundle_dir_to_oci_tar(&sdir).unwrap_err();
            assert!(err.contains("symlink"), "{err}");
        }
    }

    #[test]
    fn pack_oci_layout_dir_round_trips_into_installable_tar() {
        let tmp = tempfile::tempdir().unwrap();
        let plain_dir = tmp.path().join("plain");
        write_bundle(
            &plain_dir,
            sample_manifest(),
            &[
                ("hello.wasm", b"\x00asm\x01\x00\x00\x00"),
                ("assets/entry.js", b"export {};"),
            ],
        );
        let (initial_tar, expected_digest) =
            pack_bundle_dir_to_oci_tar_with_digest(&plain_dir).unwrap();
        let layout_dir = tmp.path().join("demo.oci");
        std::fs::create_dir_all(&layout_dir).unwrap();
        tar::Archive::new(initial_tar.as_slice())
            .unpack(&layout_dir)
            .unwrap();

        let tar_bytes = pack_oci_layout_dir_to_tar(&layout_dir).unwrap();
        let verified = load_oci_tar_bytes(&tar_bytes).unwrap();
        assert_eq!(verified.manifest_digest, expected_digest);
        assert_eq!(verified.bundle_manifest.name, "hello-bundle");
    }
}
