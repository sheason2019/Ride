//! Minimal OCI Image Layout packaging for installation tests.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use ride_kernel::bundle::{
    OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, RIDE_ASSETS_LAYER_MEDIA_TYPE,
    RIDE_MODULE_METADATA_MEDIA_TYPE, RIDE_WASM_MEDIA_TYPE, WASM_CONFIG_MEDIA_TYPE, WasmOciConfig,
    inspect_wasm_component_meta, sha256_hex,
};
use serde_json::json;

#[derive(Debug, Clone)]
pub struct OciLayerSpec {
    pub title: String,
    pub bytes: Vec<u8>,
    pub media_type: String,
    pub assets_prefix: Option<String>,
}

pub fn wasm_layer(title: &str, bytes: &[u8]) -> OciLayerSpec {
    OciLayerSpec {
        title: title.to_string(),
        bytes: bytes.to_vec(),
        media_type: RIDE_WASM_MEDIA_TYPE.to_string(),
        assets_prefix: None,
    }
}

pub fn assets_layer(prefix: &str, files: &[(&str, &[u8])]) -> OciLayerSpec {
    OciLayerSpec {
        title: format!("{}.tar.gz", prefix.trim_end_matches('/')),
        bytes: assets_tar_gz(files),
        media_type: RIDE_ASSETS_LAYER_MEDIA_TYPE.to_string(),
        assets_prefix: Some(prefix.to_string()),
    }
}

pub fn assets_tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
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

fn layout_entries(module_json: &str, layers: &[OciLayerSpec]) -> BTreeMap<String, Vec<u8>> {
    let mut all_layers = layers.to_vec();
    all_layers.push(OciLayerSpec {
        title: "module.json".to_string(),
        bytes: module_json.as_bytes().to_vec(),
        media_type: RIDE_MODULE_METADATA_MEDIA_TYPE.to_string(),
        assets_prefix: None,
    });

    let mut layer_digests = Vec::new();
    let mut component = None;
    let mut layer_json = Vec::with_capacity(all_layers.len());
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::with_capacity(all_layers.len());
    for layer in &all_layers {
        let sha = sha256_hex(&layer.bytes);
        if layer.media_type == RIDE_WASM_MEDIA_TYPE {
            layer_digests.push(format!("sha256:{sha}"));
            if component.is_none() {
                component = inspect_wasm_component_meta(&layer.bytes).unwrap_or(None);
            }
        }
        let mut annotations = serde_json::json!({
            "org.opencontainers.image.title": layer.title,
        });
        if let Some(prefix) = &layer.assets_prefix {
            annotations["dev.ride.assets.prefix"] = json!(prefix);
        }
        layer_json.push(json!({
            "mediaType": layer.media_type,
            "digest": format!("sha256:{sha}"),
            "size": layer.bytes.len(),
            "annotations": annotations,
        }));
        blobs.push((sha, layer.bytes.clone()));
    }

    let wasm_cfg = WasmOciConfig {
        created: None,
        architecture: "wasm".to_string(),
        os: "wasip3".to_string(),
        layer_digests,
        component,
    };
    let config_bytes = serde_json::to_vec_pretty(&wasm_cfg).unwrap();
    let config_sha = sha256_hex(&config_bytes);

    let parsed: serde_json::Value = serde_json::from_str(module_json).unwrap_or(json!({}));
    let mut manifest_annotations = serde_json::json!({});
    if let Some(id) = parsed["id"].as_str() {
        manifest_annotations["org.opencontainers.image.title"] = json!(id);
    }
    if let Some(version) = parsed["version"].as_str() {
        manifest_annotations["org.opencontainers.image.version"] = json!(version);
    }
    if let Some(protocol) = parsed["protocol"].as_str() {
        manifest_annotations["dev.ride.protocol"] = json!(protocol);
    }
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "config": {
            "mediaType": WASM_CONFIG_MEDIA_TYPE,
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
        "mediaType": OCI_INDEX_MEDIA_TYPE,
        "manifests": [{
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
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
    entries.insert(format!("blobs/sha256/{config_sha}"), config_bytes);
    entries.insert(format!("blobs/sha256/{manifest_sha}"), manifest_bytes);
    for (sha, bytes) in blobs {
        entries.insert(format!("blobs/sha256/{sha}"), bytes);
    }
    entries
}

pub fn oci_tar_bytes(module_json: &str, layers: &[OciLayerSpec]) -> Vec<u8> {
    tar_bytes(&layout_entries(module_json, layers))
}

pub fn oci_tar_gz_bytes(module_json: &str, layers: &[OciLayerSpec]) -> Vec<u8> {
    gzip(&oci_tar_bytes(module_json, layers))
}

pub fn bundle_dir_oci_tar(dir: &Path) -> Vec<u8> {
    ride_kernel::bundle::pack_module_dir_to_oci_tar(dir)
        .unwrap_or_else(|err| panic!("pack module dir {}: {err}", dir.display()))
}
