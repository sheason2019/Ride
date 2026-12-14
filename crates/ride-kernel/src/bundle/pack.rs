//! Pack a plain bundle directory as an OCI tar archive: `bundle.json` as the
//! config blob, one layer per wasm / tui wasm file and per UI assets
//! directory the manifest names, plus the layout index — the exact shape
//! [`super::layout::load_oci_tar_bytes`] verifies on install.
//!
//! This is the write side of the install contract, shared by the CLI's
//! `bundle pack` / plain-directory install path and the test fixtures, so a
//! directory an agent or a developer assembles by hand (`bundle.json` +
//! `ui/` + optional `*.wasm`) becomes an installable archive without any
//! external tooling. Packing is deterministic — sorted entries, fixed tar
//! metadata — so identical input directories produce identical bytes.
//! Every file read obeys the same confinement as install-time unpacking:
//! manifest-named paths must stay inside the bundle and symlinks are
//! refused, and the packed total must fit the artifact size cap.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::json;

use super::archive::{self, MAX_BUNDLE_ARTIFACT_BYTES};
use super::distribute::{pack_ui_tar_gz, read_confined_file};
use super::oci_contract::{
    MAX_CONFIG_BYTES, MAX_OCI_LAYERS, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE,
    RIDE_BUNDLE_ARTIFACT_TYPE, RIDE_BUNDLE_CONFIG_MEDIA_TYPE, RIDE_UI_LAYER_MEDIA_TYPE,
    RIDE_WASM_MEDIA_TYPE,
};
use super::{confined_source_file, sha256_hex, valid_bundle_name};
use crate::wasm::{BundleManifest, ModuleTarget};

struct PackLayer {
    title: String,
    media_type: String,
    role: &'static str,
    targets: BTreeSet<String>,
    modules: BTreeSet<String>,
    ui_prefix: Option<String>,
    bytes: Vec<u8>,
}

/// Merge one manifest reference into the layer list: a file named by several
/// modules becomes one layer whose annotations name every referer, exactly
/// what install-side alignment expects. The same title backed by different
/// bytes is a contradiction and is refused rather than silently picked.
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
        existing.targets.extend(layer.targets);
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

/// Pack the plain bundle directory at `dir` (`bundle.json` plus the wasm and
/// UI files its manifest names) into `.oci.tar` bytes ready for
/// `bundles_install`. A module with only `ui` and no `wasm` packs as a pure
/// UI bundle with no wasm layers.
pub fn pack_bundle_dir_to_oci_tar(dir: &Path) -> Result<Vec<u8>, String> {
    Ok(pack_bundle_dir(dir)?.0)
}

/// [`pack_bundle_dir_to_oci_tar`] plus the OCI manifest digest
/// (`sha256:<hex>`), so a caller can pin or print the exact artifact it just
/// packed — the value `oras cp` / `oras tag` address as `@sha256:<hex>`.
pub fn pack_bundle_dir_to_oci_tar_with_digest(dir: &Path) -> Result<(Vec<u8>, String), String> {
    pack_bundle_dir(dir)
}

/// Validates a local OCI Image Layout directory (`oci-layout` + `index.json`
/// + `blobs/sha256/*`) and serializes it into `.oci.tar` bytes suitable for
///   uploading to a remote daemon via `bundles_install`.
pub fn pack_oci_layout_dir_to_tar(dir: &Path) -> Result<Vec<u8>, String> {
    super::layout::load_oci_layout(dir)?;
    let entries = super::layout::read_layout_dir(dir)?;
    tar_bytes(&entries)
}

/// What a local install path resolves to for a daemon client: loopback daemons
/// read the canonical disk path directly, while remote daemons receive a
/// packed `.oci.tar` payload over the bundle RPC channel.
pub enum LocalBundlePayload {
    Path(PathBuf),
    Archive(Vec<u8>),
}

/// Resolves a local bundle source (`<name>.oci` layout dir, `.oci.tar` /
/// `.oci.tar.gz` archive, or optionally a plain directory containing
/// `bundle.json`) into the payload expected by either a loopback or remote
/// daemon.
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

    let layers = collect_layers(&manifest, dir, &canon_root)?;
    layout_entries(&manifest, config_bytes, layers)
}

fn collect_layers(
    manifest: &BundleManifest,
    dir: &Path,
    canon_root: &Path,
) -> Result<Vec<PackLayer>, String> {
    let mut layers: Vec<PackLayer> = Vec::new();
    for module in &manifest.modules {
        let target = match module.target {
            ModuleTarget::Kernel => "kernel",
            ModuleTarget::Client => "client",
        };
        let named = |title: String,
                     media_type: &str,
                     role: &'static str,
                     layer_target: &str,
                     bytes: Vec<u8>|
         -> PackLayer {
            PackLayer {
                title,
                media_type: media_type.to_string(),
                role,
                targets: BTreeSet::from([layer_target.to_string()]),
                modules: BTreeSet::from([module.name.clone()]),
                ui_prefix: None,
                bytes,
            }
        };
        if let Some(wasm) = module.wasm.as_deref() {
            let rel = archive::safe_relative(wasm)?;
            let bytes = read_confined_file(dir, &dir.join(&rel))?;
            add_layer(
                &mut layers,
                named(
                    slash_path(&rel),
                    RIDE_WASM_MEDIA_TYPE,
                    "module-wasm",
                    target,
                    bytes,
                ),
            )?;
        }
        if let Some(tui) = module.tui.as_ref() {
            let rel = archive::safe_relative(&tui.normalized_wasm())?;
            let bytes = read_confined_file(dir, &dir.join(&rel))?;
            add_layer(
                &mut layers,
                named(
                    slash_path(&rel),
                    RIDE_WASM_MEDIA_TYPE,
                    "tui-wasm",
                    "tui",
                    bytes,
                ),
            )?;
        }
        if let Some(ui) = module.ui.as_ref() {
            let assets_rel = archive::safe_relative(&ui.normalized_assets())?;
            let entry_rel = archive::safe_relative(&ui.normalized_entry())?;
            // Fail at pack time, not install time, when the declared entry
            // file is missing; the confined read also refuses symlinks.
            let _ = confined_source_file(canon_root, dir, &entry_rel)?;
            let bytes = pack_ui_tar_gz(dir, &dir.join(&assets_rel))?;
            let prefix = slash_path(&assets_rel);
            let mut layer = named(
                format!("{prefix}.tar.gz"),
                RIDE_UI_LAYER_MEDIA_TYPE,
                "module-ui",
                "ui",
                bytes,
            );
            layer.ui_prefix = Some(prefix);
            add_layer(&mut layers, layer)?;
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
                "dev.ride.targets": csv(&layer.targets),
                "dev.ride.modules": csv(&layer.modules),
            });
            if let Some(prefix) = &layer.ui_prefix {
                annotations["dev.ride.ui.prefix"] = json!(prefix);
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
    use crate::wasm::PROTOCOL_VERSION;

    fn tar_entry(bytes: &[u8], wanted: &str) -> Vec<u8> {
        use std::io::Read;
        let mut archive = tar::Archive::new(bytes);
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            if entry.path().unwrap().to_string_lossy() == wanted {
                let mut out = Vec::new();
                entry.read_to_end(&mut out).unwrap();
                return out;
            }
        }
        panic!("tar entry `{wanted}` missing");
    }

    fn write_bundle(dir: &Path, manifest: serde_json::Value, files: &[(&str, &[u8])]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("bundle.json"), manifest.to_string()).unwrap();
        for (rel, bytes) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    fn pure_ui_manifest() -> serde_json::Value {
        json!({
            "name": "hello-bundle",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "modules": [{
                "name": "hello",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": {
                    "mode": "esm",
                    "entry": "ui/entry.js",
                    "assets": "ui",
                    "routes": [{ "path": "/hello", "title": "Hello", "placement": "sidebar" }],
                },
            }],
        })
    }

    #[test]
    fn a_pure_ui_directory_packs_and_verifies_as_an_oci_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hello-bundle");
        write_bundle(
            &dir,
            pure_ui_manifest(),
            &[("ui/entry.js", b"export function mount() {}")],
        );
        let tar = pack_bundle_dir_to_oci_tar(&dir).expect("packs");
        // Packing the same directory again is byte-identical.
        assert_eq!(pack_bundle_dir_to_oci_tar(&dir).expect("packs again"), tar);

        // The index descriptor carries the ref.name annotation oras needs to
        // address this layout by version, plus the bundle identity the
        // registry-side contract checks.
        let (tar_with_digest, manifest_digest) =
            pack_bundle_dir_to_oci_tar_with_digest(&dir).expect("packs with digest");
        assert_eq!(tar_with_digest, tar);
        let index: serde_json::Value =
            serde_json::from_slice(&tar_entry(&tar, "index.json")).expect("index parses");
        let descriptor = &index["manifests"][0];
        assert_eq!(descriptor["digest"], json!(manifest_digest));
        let annotations = &descriptor["annotations"];
        assert_eq!(
            annotations["org.opencontainers.image.ref.name"],
            json!("0.1.0")
        );
        assert_eq!(annotations["dev.ride.bundle.name"], json!("hello-bundle"));
        assert_eq!(annotations["dev.ride.protocol"], json!(PROTOCOL_VERSION));

        let verified = load_oci_tar_bytes(&tar).expect("installed-side verification");
        assert_eq!(verified.bundle_manifest.name, "hello-bundle");
        assert_eq!(verified.validated.layers.len(), 1);
        assert_eq!(
            verified.validated.layers[0].role,
            super::super::oci_contract::OciLayerRole::ModuleUi
        );
        assert_eq!(
            verified.validated.layers[0].ui_prefix.as_deref(),
            Some("ui")
        );
        assert_eq!(verified.validated.layers[0].targets, ["ui"]);
    }

    #[test]
    fn a_wasm_module_directory_packs_its_named_files_as_layers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("wasm-bundle");
        let wasm_bytes = b"\x00asm\x01\x00\x00\x00demo";
        let manifest = json!({
            "name": "wasm-bundle",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "modules": [{
                "name": "demo-mod",
                "version": "0.1.0",
                "target": "client",
                "phase": "extension",
                "wasm": "demo.wasm",
                "ui": {
                    "mode": "esm",
                    "entry": "ui/demo/entry.js",
                    "assets": "ui/demo",
                    "routes": [{ "path": "/demo", "title": "Demo", "placement": "sidebar" }],
                },
            }],
        });
        write_bundle(
            &dir,
            manifest,
            &[
                ("demo.wasm", wasm_bytes),
                ("ui/demo/entry.js", b"export default 1;"),
            ],
        );
        let tar = pack_bundle_dir_to_oci_tar(&dir).expect("packs");
        let verified = load_oci_tar_bytes(&tar).expect("verifies");
        assert_eq!(verified.validated.layers.len(), 2);
        use crate::bundle::oci_contract::OciLayerRole;
        let layer_targets = |role: OciLayerRole| {
            verified
                .validated
                .layers
                .iter()
                .find(|l| l.role == role)
                .expect("layer present")
                .targets
                .clone()
        };
        assert_eq!(layer_targets(OciLayerRole::ModuleWasm), ["client"]);
        assert_eq!(layer_targets(OciLayerRole::ModuleUi), ["ui"]);
        let wasm_sha = sha256_hex(wasm_bytes);
        assert_eq!(
            verified.blobs.get(&wasm_sha).map(Vec::as_slice),
            Some(wasm_bytes.as_slice())
        );
    }

    fn tui_block() -> serde_json::Value {
        json!({
            "wasm": "tui/view.wasm",
            "routes": [{
                "path": "/demo",
                "label": "Demo",
                "presentation": "modal",
                "order": 5,
                "is_default": true,
            }],
            "commands": [{
                "id": "demo.open",
                "label": "Open Demo",
                "route_path": "/demo",
                "presentation": "modal",
                "shortcut_hint": "Ctrl+M",
            }],
            "shared_context_topics": ["demo.topic"],
            "capabilities": ["storage:self"],
        })
    }

    #[test]
    fn a_tui_module_directory_packs_a_tui_targeted_layer() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tui-bundle");
        let manifest = json!({
            "name": "tui-bundle",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "modules": [{
                "name": "demo-tui-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "tui": tui_block(),
            }],
        });
        write_bundle(
            &dir,
            manifest,
            &[("tui/view.wasm", b"\x00asm\x01\x00\x00\x00tui")],
        );
        let tar = pack_bundle_dir_to_oci_tar(&dir).expect("packs");
        let verified = load_oci_tar_bytes(&tar).expect("verifies");
        assert_eq!(verified.validated.layers.len(), 1);
        assert_eq!(
            verified.validated.layers[0].role,
            super::super::oci_contract::OciLayerRole::TuiWasm
        );
        assert_eq!(verified.validated.layers[0].targets, ["tui"]);
    }

    #[test]
    fn packing_refuses_one_file_named_as_two_layer_roles() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("conflict-bundle");
        let mut tui = tui_block();
        tui["wasm"] = json!("shared.wasm");
        let manifest = json!({
            "name": "conflict-bundle",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "modules": [{
                "name": "demo-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "wasm": "shared.wasm",
                "tui": tui,
            }],
        });
        write_bundle(
            &dir,
            manifest,
            &[("shared.wasm", b"\x00asm\x01\x00\x00\x00x")],
        );
        let err = pack_bundle_dir_to_oci_tar(&dir).unwrap_err();
        assert!(err.contains("both"), "{err}");
    }

    #[test]
    fn packing_refuses_traversal_missing_manifest_and_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let err = pack_bundle_dir_to_oci_tar(&tmp.path().join("nope")).unwrap_err();
        assert!(err.contains("No such file"), "{err}");

        let mut manifest = pure_ui_manifest();
        manifest["modules"][0]["wasm"] = json!("../escape.wasm");
        let dir = tmp.path().join("escape");
        write_bundle(&dir, manifest, &[("ui/entry.js", b"x")]);
        assert!(
            pack_bundle_dir_to_oci_tar(&dir).is_err(),
            "traversal refused"
        );

        let dir = tmp.path().join("missing-wasm");
        let mut manifest = pure_ui_manifest();
        manifest["modules"][0]["wasm"] = json!("gone.wasm");
        write_bundle(&dir, manifest, &[("ui/entry.js", b"x")]);
        let err = pack_bundle_dir_to_oci_tar(&dir).unwrap_err();
        assert!(err.contains("gone.wasm"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn packing_refuses_symlinked_bundle_files() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside.js");
        std::fs::write(&outside, b"secret").unwrap();
        let dir = tmp.path().join("symlink-bundle");
        write_bundle(
            &dir,
            pure_ui_manifest(),
            &[("ui/other.js", b"export const x = 1;")],
        );
        std::os::unix::fs::symlink(&outside, dir.join("ui/entry.js")).unwrap();
        let err = pack_bundle_dir_to_oci_tar(&dir).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
    }

    #[test]
    fn pack_oci_layout_dir_round_trips_into_installable_tar() {
        let tmp = tempfile::tempdir().unwrap();
        let plain_dir = tmp.path().join("plain");
        write_bundle(
            &plain_dir,
            pure_ui_manifest(),
            &[("ui/entry.js", b"export function render() { return 'ok'; }")],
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
