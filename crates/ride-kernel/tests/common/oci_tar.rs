//! Minimal OCI Image Layout packaging for installation tests: a `bundle.json`
//! config, one layer per file the manifest names, and the layout index,
//! packed as a plain `.oci.tar` or gzipped `.oci.tar.gz`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use ride_kernel::bundle::sha256_hex;
use serde_json::json;

#[derive(Debug, Clone)]
pub struct OciLayerSpec {
    pub title: String,
    pub bytes: Vec<u8>,
    pub media_type: String,
    pub role: String,
    pub targets: String,
    pub modules: String,
    pub ui_prefix: Option<String>,
}

pub fn wasm_layer(title: &str, bytes: &[u8], target: &str, module: &str) -> OciLayerSpec {
    OciLayerSpec {
        title: title.to_string(),
        bytes: bytes.to_vec(),
        media_type: "application/wasm".to_string(),
        role: "module-wasm".to_string(),
        targets: target.to_string(),
        modules: module.to_string(),
        ui_prefix: None,
    }
}

pub fn tui_layer(title: &str, bytes: &[u8], target: &str, module: &str) -> OciLayerSpec {
    let mut layer = wasm_layer(title, bytes, target, module);
    layer.role = "tui-wasm".to_string();
    layer
}

pub fn ui_layer(prefix: &str, files: &[(&str, &[u8])], module: &str) -> OciLayerSpec {
    OciLayerSpec {
        title: format!("{}.tar.gz", prefix.trim_end_matches('/')),
        bytes: ui_tar_gz(files),
        media_type: "application/vnd.ride.ui.v1.tar+gzip".to_string(),
        role: "module-ui".to_string(),
        targets: "ui".to_string(),
        modules: module.to_string(),
        ui_prefix: Some(prefix.to_string()),
    }
}

pub fn ui_tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut sorted: Vec<(&str, &[u8])> = files.to_vec();
    sorted.sort_by_key(|(name, _)| *name);
    let mut gz = Vec::new();
    {
        let encoder = GzEncoder::new(&mut gz, Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in sorted {
            let mut hdr = tar::Header::new_ustar();
            hdr.set_size(bytes.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_mtime(0);
            hdr.set_cksum();
            builder.append_data(&mut hdr, name, bytes).unwrap();
        }
        builder.finish().unwrap();
    }
    gz
}

pub fn read_tar_gz_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = tar::Archive::new(GzDecoder::new(bytes));
    let mut out = Vec::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        out.push((name, content));
    }
    out
}

fn tar_bytes(entries: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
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
                .unwrap();
        }
        builder.finish().unwrap();
    }
    buf
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gz = Vec::new();
    {
        let mut encoder = GzEncoder::new(&mut gz, Compression::default());
        use std::io::Write as _;
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap();
    }
    gz
}

fn layout_entries(config: &str, layers: &[OciLayerSpec]) -> BTreeMap<String, Vec<u8>> {
    let config_bytes = config.as_bytes();
    let config_sha = sha256_hex(config_bytes);
    let mut layer_json = Vec::with_capacity(layers.len());
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::with_capacity(layers.len());
    for layer in layers {
        let sha = sha256_hex(&layer.bytes);
        let mut annotations = serde_json::json!({
            "org.opencontainers.image.title": layer.title,
            "dev.ride.role": layer.role,
            "dev.ride.targets": layer.targets,
            "dev.ride.modules": layer.modules,
        });
        if let Some(prefix) = &layer.ui_prefix {
            annotations["dev.ride.ui.prefix"] = json!(prefix);
        }
        layer_json.push(json!({
            "mediaType": layer.media_type,
            "digest": format!("sha256:{sha}"),
            "size": layer.bytes.len(),
            "annotations": annotations,
        }));
        blobs.push((sha, layer.bytes.clone()));
    }

    let parsed: serde_json::Value = serde_json::from_str(config).unwrap_or(json!({}));
    let mut manifest_annotations = serde_json::json!({});
    if let Some(name) = parsed["name"].as_str() {
        manifest_annotations["dev.ride.bundle.name"] = json!(name);
        manifest_annotations["org.opencontainers.image.title"] = json!(name);
    }
    if let Some(version) = parsed["version"].as_str() {
        manifest_annotations["org.opencontainers.image.version"] = json!(version);
    }
    if let Some(protocol) = parsed["protocol"].as_str() {
        manifest_annotations["dev.ride.protocol"] = json!(protocol);
    }
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "artifactType": "application/vnd.ride.bundle.v1",
        "config": {
            "mediaType": "application/vnd.ride.bundle.config.v1+json",
            "digest": format!("sha256:{config_sha}"),
            "size": config_bytes.len()
        },
        "layers": layer_json,
        "annotations": manifest_annotations,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let manifest_sha = sha256_hex(&manifest_bytes);
    let index = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.index.v1+json",
        "manifests": [{
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": format!("sha256:{manifest_sha}"),
            "size": manifest_bytes.len()
        }]
    });

    let mut entries = BTreeMap::new();
    entries.insert(
        "oci-layout".to_string(),
        br#"{"imageLayoutVersion":"1.0.0"}"#.to_vec(),
    );
    entries.insert(
        "index.json".to_string(),
        serde_json::to_vec_pretty(&index).unwrap(),
    );
    entries.insert(format!("blobs/sha256/{config_sha}"), config_bytes.to_vec());
    entries.insert(format!("blobs/sha256/{manifest_sha}"), manifest_bytes);
    for (sha, bytes) in blobs {
        entries.insert(format!("blobs/sha256/{sha}"), bytes);
    }
    entries
}

pub fn oci_tar_bytes(config: &str, layers: &[OciLayerSpec]) -> Vec<u8> {
    tar_bytes(&layout_entries(config, layers))
}

pub fn oci_tar_gz_bytes(config: &str, layers: &[OciLayerSpec]) -> Vec<u8> {
    gzip(&oci_tar_bytes(config, layers))
}

/// Pack a plain bundle directory (`bundle.json` plus the files its manifest
/// names) as an OCI tar via the kernel's production packer — fixtures and
/// the CLI share one implementation, so tests pack exactly what installs.
pub fn bundle_dir_oci_tar(dir: &Path) -> Vec<u8> {
    ride_kernel::bundle::pack_bundle_dir_to_oci_tar(dir)
        .unwrap_or_else(|err| panic!("pack bundle dir {}: {err}", dir.display()))
}
