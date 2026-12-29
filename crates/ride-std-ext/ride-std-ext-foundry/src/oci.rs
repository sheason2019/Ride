//! Deterministic CNCF Wasm OCI packing and optional `license.json` validation
//! for Foundry JS modules.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tar::{Builder, Header};
use walkdir::WalkDir;

use crate::templates::JS_RUNTIME_WASM;
use crate::workspace::{slash_rel, ws_dir};

pub const OCI_INDEX_MEDIA_TYPE: &str = "application/vnd.oci.image.index.v1+json";
pub const OCI_MANIFEST_MEDIA_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
pub const WASM_CONFIG_MEDIA_TYPE: &str = "application/vnd.wasm.config.v0+json";
pub const RIDE_WASM_MEDIA_TYPE: &str = "application/wasm";
pub const RIDE_MODULE_METADATA_MEDIA_TYPE: &str = "application/vnd.ride.module.v1+json";
pub const RIDE_LICENSE_MEDIA_TYPE: &str = "application/vnd.ride.license.v1+json";
pub const RIDE_ASSETS_LAYER_MEDIA_TYPE: &str = "application/vnd.ride.assets.v1.tar+gzip";
const MAX_LICENSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackSummary {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub size_bytes: usize,
}

#[derive(Deserialize)]
struct DeclaredDependency {
    name: String,
    #[serde(default)]
    version: Option<String>,
    license: String,
    #[serde(default)]
    ecosystem: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    authors: Option<String>,
    #[serde(default)]
    notice: Option<String>,
}

#[derive(Deserialize)]
struct LicenseManifest {
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    dependencies: Vec<DeclaredDependency>,
}

fn normalized_spdx_non_empty(raw: &str) -> Option<String> {
    let words = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return None;
    }
    let expr = if !words.contains(['(', ')']) && words.contains('/') {
        words
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" OR ")
    } else {
        words
    };
    (!expr.is_empty()).then_some(expr)
}

pub(crate) struct LicenseLayer {
    pub bytes: Vec<u8>,
    pub declared_license: Option<String>,
}

pub(crate) fn read_optional_license_file(dir: &Path) -> Result<Option<LicenseLayer>, String> {
    let path = dir.join("license.json");
    if !path.exists() {
        return Ok(None);
    }
    let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("stat license.json: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("license.json must be a regular file".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("read license.json: {e}"))?;
    if bytes.len() > MAX_LICENSE_BYTES {
        return Err(format!(
            "license.json is {} bytes, exceeding {MAX_LICENSE_BYTES} byte limit",
            bytes.len()
        ));
    }
    let parsed: LicenseManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid license.json: {e}"))?;
    let declared_license = match parsed.license.as_deref() {
        None => None,
        Some(raw) => Some(normalized_spdx_non_empty(raw).ok_or_else(|| {
            "license.json: `license` must be a non-empty SPDX expression".to_string()
        })?),
    };
    for (idx, dep) in parsed.dependencies.iter().enumerate() {
        let name = dep.name.trim();
        if name.is_empty() {
            return Err(format!(
                "license.json: `dependencies[{idx}].name` must be non-empty"
            ));
        }
        if normalized_spdx_non_empty(&dep.license).is_none() {
            return Err(format!(
                "license.json: `dependencies[{idx}].license` for `{name}` must be non-empty"
            ));
        }
        for (field, opt) in [
            ("version", &dep.version),
            ("ecosystem", &dep.ecosystem),
            ("repository", &dep.repository),
            ("authors", &dep.authors),
            ("notice", &dep.notice),
        ] {
            if opt.as_deref().is_some_and(|s| s.contains('\0')) {
                return Err(format!(
                    "license.json: `dependencies[{idx}].{field}` contains NUL byte"
                ));
            }
        }
    }
    Ok(Some(LicenseLayer {
        bytes,
        declared_license,
    }))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let mut out = String::with_capacity(64);
    for b in hasher.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn append_tar_file(builder: &mut Builder<Vec<u8>>, path: &str, data: &[u8]) -> Result<(), String> {
    let mut hdr = Header::new_gnu();
    hdr.set_size(data.len() as u64);
    hdr.set_mode(0o644);
    hdr.set_uid(0);
    hdr.set_gid(0);
    hdr.set_mtime(0);
    hdr.set_cksum();
    builder
        .append_data(&mut hdr, path, data)
        .map_err(|e| format!("tar append `{path}`: {e}"))
}

fn pack_assets_tar_gz(assets_dir: &Path) -> Result<Vec<u8>, String> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in WalkDir::new(assets_dir).follow_links(false) {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().is_symlink() {
            return Err(format!("symlink forbidden: {}", entry.path().display()));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(assets_dir)
            .map_err(|e| e.to_string())?;
        files.insert(slash_rel(rel), entry.path().to_path_buf());
    }
    let mut inner = Builder::new(Vec::new());
    inner.mode(tar::HeaderMode::Deterministic);
    for (rel, full) in files {
        let data = std::fs::read(&full).map_err(|e| e.to_string())?;
        append_tar_file(&mut inner, &rel, &data)?;
    }
    let tar_bytes = inner.into_inner().map_err(|e| e.to_string())?;
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar_bytes).map_err(|e| e.to_string())?;
    gz.finish().map_err(|e| e.to_string())
}

pub fn pack_workspace_oci_tar(
    root: &Path,
    name: &str,
    runtime_wasm_bytes: &[u8],
) -> Result<(Vec<u8>, PackSummary), String> {
    if runtime_wasm_bytes.len() < 8
        || &runtime_wasm_bytes[0..4] != b"\0asm"
        || runtime_wasm_bytes[4..8] != [0x0d, 0x00, 0x01, 0x00]
    {
        return Err("bundled ride_js_runtime.wasm is missing or not a WASM component".into());
    }
    let dir = ws_dir(root, name)?;
    let manifest_bytes =
        std::fs::read(dir.join("module.json")).map_err(|e| format!("read module.json: {e}"))?;
    let manifest_val: Value =
        serde_json::from_slice(&manifest_bytes).map_err(|e| format!("parse module.json: {e}"))?;
    let id = manifest_val
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "module.json missing `id`".to_string())?
        .to_string();
    let version = manifest_val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.1.0")
        .to_string();

    let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut insert_blob = |data: Vec<u8>| -> (String, usize) {
        let hash = sha256_hex(&data);
        let len = data.len();
        blobs.entry(hash.clone()).or_insert(data);
        (hash, len)
    };

    let (wasm_hash, wasm_len) = insert_blob(runtime_wasm_bytes.to_vec());
    let (meta_hash, meta_len) = insert_blob(manifest_bytes);
    let license_layer = read_optional_license_file(&dir)?;
    let gz_bytes = pack_assets_tar_gz(&dir.join("assets"))?;
    let (assets_hash, assets_len) = insert_blob(gz_bytes);
    let cfg = json!({
        "architecture": "wasm",
        "os": "wasip3",
        "layerDigests": [format!("sha256:{wasm_hash}")]
    });
    let (cfg_hash, cfg_len) = insert_blob(serde_json::to_vec(&cfg).map_err(|e| e.to_string())?);

    let mut layers = vec![
        json!({
            "mediaType": RIDE_WASM_MEDIA_TYPE,
            "digest": format!("sha256:{wasm_hash}"),
            "size": wasm_len,
            "annotations": { "org.opencontainers.image.title": JS_RUNTIME_WASM }
        }),
        json!({
            "mediaType": RIDE_MODULE_METADATA_MEDIA_TYPE,
            "digest": format!("sha256:{meta_hash}"),
            "size": meta_len,
            "annotations": { "org.opencontainers.image.title": "module.json" }
        }),
    ];
    let mut annotations = json!({
        "org.opencontainers.image.title": id,
        "org.opencontainers.image.version": version
    });
    if let Some(layer) = license_layer {
        let (lic_hash, lic_len) = insert_blob(layer.bytes);
        layers.push(json!({
            "mediaType": RIDE_LICENSE_MEDIA_TYPE,
            "digest": format!("sha256:{lic_hash}"),
            "size": lic_len,
            "annotations": { "org.opencontainers.image.title": "license.json" }
        }));
        if let Some(lic) = layer.declared_license {
            annotations["org.opencontainers.image.licenses"] = json!(lic);
        }
    }
    layers.push(json!({
        "mediaType": RIDE_ASSETS_LAYER_MEDIA_TYPE,
        "digest": format!("sha256:{assets_hash}"),
        "size": assets_len,
        "annotations": {
            "org.opencontainers.image.title": "assets.tar.gz",
            "dev.ride.assets.prefix": "assets"
        }
    }));

    let oci_manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "config": {
            "mediaType": WASM_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{cfg_hash}"),
            "size": cfg_len
        },
        "layers": layers,
        "annotations": annotations
    });
    let (img_hash, img_len) =
        insert_blob(serde_json::to_vec(&oci_manifest).map_err(|e| e.to_string())?);
    let index = json!({
        "schemaVersion": 2,
        "mediaType": OCI_INDEX_MEDIA_TYPE,
        "manifests": [{
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
            "digest": format!("sha256:{img_hash}"),
            "size": img_len,
            "annotations": {
                "org.opencontainers.image.ref.name": version,
                "org.opencontainers.image.title": id
            }
        }]
    });
    let index_bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    let mut outer = Builder::new(Vec::new());
    outer.mode(tar::HeaderMode::Deterministic);
    append_tar_file(
        &mut outer,
        "oci-layout",
        br#"{"imageLayoutVersion":"1.0.0"}"#,
    )?;
    append_tar_file(&mut outer, "index.json", &index_bytes)?;
    for (hash, data) in blobs {
        append_tar_file(&mut outer, &format!("blobs/sha256/{hash}"), &data)?;
    }
    let archive = outer.into_inner().map_err(|e| e.to_string())?;
    Ok((
        archive.clone(),
        PackSummary {
            id,
            version,
            digest: format!("sha256:{img_hash}"),
            size_bytes: archive.len(),
        },
    ))
}
