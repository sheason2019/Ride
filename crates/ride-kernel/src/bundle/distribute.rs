//! Peer-synced bundle manifest generation, content-addressed blob lookup,
//! and guest preparation for peer nodes pulling modules from center.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use tar::Builder;

use super::archive;
use super::cas::{BlobCas, OciAssetIndex};
use super::install::ModuleLoader;
use super::state::BundleState;
use super::{
    BundleDirs, PeerBundleManifest, PeerBundleModuleEntry, is_valid_sha256_hex,
    module_approved_permissions, module_effectively_enabled, sha256_hex,
};
use crate::wasm::{BundleManifest, DangerousPermission, ModuleManifest};

#[derive(Clone)]
pub(super) struct PeerManifestCache {
    generation: u64,
    manifest: PeerBundleManifest,
    assets_blobs: HashMap<String, Vec<u8>>,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
}

struct PeerBundleSource {
    manifest: BundleManifest,
    code_dir: PathBuf,
    state: BundleState,
}

struct CacheBuildState<'a> {
    cas: &'a BlobCas,
    assets_cache: BTreeMap<PathBuf, Vec<u8>>,
    assets_blobs: HashMap<String, Vec<u8>>,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
}

impl ModuleLoader {
    fn collect_peer_sources(&self) -> Result<Vec<PeerBundleSource>, String> {
        let mut out = Vec::new();
        for state in self.list()? {
            if state.last_error.is_some() {
                continue;
            }
            let dirs = BundleDirs::new(&self.context().paths, &state.name);
            if !dirs.code().join(archive::MANIFEST).is_file() {
                continue;
            }
            let Ok(manifest) = self.installed_manifest(&dirs) else {
                continue;
            };
            let has_enabled_module = manifest
                .modules
                .iter()
                .any(|m| m.wasm.is_some() && module_effectively_enabled(m, &state));
            if !has_enabled_module {
                continue;
            }
            out.push(PeerBundleSource {
                manifest,
                code_dir: dirs.code(),
                state,
            });
        }
        Ok(out)
    }

    fn build_peer_manifest_cache(&self) -> Result<PeerManifestCache, String> {
        let generation = self.generation();
        if let Some(cached) = self
            .manifest_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| c.generation == generation)
        {
            return Ok(cached.clone());
        }
        let cas = BlobCas::new(self.context().paths.blob_cache());
        let mut state = CacheBuildState {
            cas: &cas,
            assets_cache: BTreeMap::new(),
            assets_blobs: HashMap::new(),
            cas_digests: HashSet::new(),
            blob_paths: HashMap::new(),
        };
        let mut modules = Vec::new();
        for src in self.collect_peer_sources()? {
            let oci_index = OciAssetIndex::load(&src.code_dir);
            for module in src
                .manifest
                .modules
                .iter()
                .filter(|m| m.wasm.is_some() && module_effectively_enabled(m, &src.state))
            {
                if let Some(entry) =
                    build_peer_module_entry(&src, module, oci_index.as_ref(), &mut state)?
                {
                    modules.push(entry);
                }
            }
        }
        let cached = PeerManifestCache {
            generation,
            manifest: PeerBundleManifest {
                generation,
                modules,
            },
            assets_blobs: state.assets_blobs,
            cas_digests: state.cas_digests,
            blob_paths: state.blob_paths,
        };
        if self.generation() == generation {
            *self
                .manifest_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(cached.clone());
        }
        Ok(cached)
    }

    pub fn peer_manifest(&self) -> Result<PeerBundleManifest, String> {
        Ok(self.build_peer_manifest_cache()?.manifest)
    }

    pub fn peer_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>, String> {
        if !is_valid_sha256_hex(sha256) {
            return Ok(None);
        }
        let cached = self.build_peer_manifest_cache()?;
        if let Some(bytes) = cached.assets_blobs.get(sha256) {
            return Ok(Some(bytes.clone()));
        }
        if cached.cas_digests.contains(sha256) {
            let cas = BlobCas::new(self.context().paths.blob_cache());
            if let Some(bytes) = cas.read_verified(sha256)? {
                return Ok(Some(bytes));
            }
        }
        if let Some(path) = cached.blob_paths.get(sha256) {
            let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
            if sha256_hex(&bytes) == sha256 {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    pub fn prepare_peer_module(
        &self,
        bundle_name: &str,
        manifest: &ModuleManifest,
        approved: &[DangerousPermission],
        assets_dir: Option<PathBuf>,
        bytes: &[u8],
    ) -> Result<Arc<dyn crate::wasm::BusModule>, String> {
        let effective = manifest.effective_permissions(approved);
        let context = self.context().bundle_context(
            bundle_name,
            &manifest.name,
            assets_dir,
            &effective.dangerous,
        );
        Ok(Arc::new(self.context().runtime.prepare_module(
            manifest.clone(),
            context,
            bytes,
        )?))
    }
}

fn build_peer_module_entry(
    src: &PeerBundleSource,
    module: &ModuleManifest,
    oci_index: Option<&OciAssetIndex>,
    state: &mut CacheBuildState<'_>,
) -> Result<Option<PeerBundleModuleEntry>, String> {
    let Some(wasm) = module.wasm.as_deref() else {
        return Ok(None);
    };
    let wasm_rel = archive::safe_relative(wasm)?;
    let wasm_key = super::pack::slash_path(&wasm_rel);
    let (wasm_sha256, wasm_size) = if let Some(blob_ref) = oci_index
        .as_ref()
        .and_then(|idx| idx.wasm_blobs.get(&wasm_key))
        && state
            .cas
            .has_verified(&blob_ref.sha256, Some(blob_ref.size))
    {
        state.cas_digests.insert(blob_ref.sha256.clone());
        (blob_ref.sha256.clone(), blob_ref.size)
    } else {
        let path = src.code_dir.join(&wasm_rel);
        let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let digest = sha256_hex(&bytes);
        state.blob_paths.entry(digest.clone()).or_insert(path);
        (digest, bytes.len() as u64)
    };
    let (assets_sha256, assets_size) = if let Some(assets_str) = module.normalized_assets() {
        let assets_rel = archive::safe_relative(&assets_str)?;
        let assets_key = super::pack::slash_path(&assets_rel);
        if let Some(blob_ref) = oci_index
            .as_ref()
            .and_then(|idx| idx.asset_layers.get(&assets_key))
            && state
                .cas
                .has_verified(&blob_ref.sha256, Some(blob_ref.size))
        {
            state.cas_digests.insert(blob_ref.sha256.clone());
            (Some(blob_ref.sha256.clone()), Some(blob_ref.size))
        } else {
            let assets_dir = src.code_dir.join(&assets_rel);
            let blob = match state.assets_cache.get(&assets_dir) {
                Some(cached) => cached.clone(),
                None => {
                    let packed = pack_assets_tar_gz(&src.code_dir, &assets_dir)?;
                    state.assets_cache.insert(assets_dir, packed.clone());
                    packed
                }
            };
            let digest = sha256_hex(&blob);
            let len = blob.len() as u64;
            state.assets_blobs.entry(digest.clone()).or_insert(blob);
            (Some(digest), Some(len))
        }
    } else {
        (None, None)
    };
    let approved = module_approved_permissions(module, &src.state);
    Ok(Some(PeerBundleModuleEntry {
        bundle: src.manifest.name.clone(),
        version: src.manifest.version.clone(),
        manifest: module.clone(),
        approved,
        wasm_sha256,
        wasm_size,
        assets_sha256,
        assets_size,
    }))
}

pub(super) fn read_confined_file(code_dir: &Path, target: &Path) -> Result<Vec<u8>, String> {
    let canon_root = code_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", code_dir.display()))?;
    let meta =
        std::fs::symlink_metadata(target).map_err(|err| format!("{}: {err}", target.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "symlink `{}` is not permitted in bundle",
            target.display()
        ));
    }
    let canon_target = target
        .canonicalize()
        .map_err(|err| format!("{}: {err}", target.display()))?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err(format!(
            "bundle file `{}` escapes bundle root",
            target.display()
        ));
    }
    std::fs::read(&canon_target).map_err(|err| format!("{}: {err}", target.display()))
}

pub(super) fn pack_assets_tar_gz(code_dir: &Path, assets_dir: &Path) -> Result<Vec<u8>, String> {
    let canon_root = code_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", code_dir.display()))?;
    let dir_meta = std::fs::symlink_metadata(assets_dir)
        .map_err(|err| format!("{}: {err}", assets_dir.display()))?;
    if dir_meta.file_type().is_symlink() {
        return Err(format!(
            "symlink `{}` is not permitted in assets",
            assets_dir.display()
        ));
    }
    let canon_assets = assets_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", assets_dir.display()))?;
    if !canon_assets.starts_with(&canon_root) || !canon_assets.is_dir() {
        return Err(format!(
            "assets `{}` escape bundle root",
            assets_dir.display()
        ));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    collect_asset_files(&canon_assets, &canon_assets, &mut files)?;
    let mut gz = Vec::new();
    {
        let encoder = GzEncoder::new(&mut gz, Compression::default());
        let mut builder = Builder::new(encoder);
        for (rel, bytes) in &files {
            let mut hdr = tar::Header::new_ustar();
            hdr.set_size(bytes.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_mtime(0);
            hdr.set_cksum();
            builder
                .append_data(&mut hdr, rel, bytes.as_slice())
                .map_err(|err| format!("assets tar.gz write error: {err}"))?;
        }
        let encoder = builder
            .into_inner()
            .map_err(|err| format!("assets tar.gz write error: {err}"))?;
        encoder
            .finish()
            .map_err(|err| format!("assets tar.gz finish error: {err}"))?;
    }
    Ok(gz)
}

fn collect_asset_files(
    canon_root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta =
            std::fs::symlink_metadata(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "symlink `{}` is not permitted in assets",
                path.display()
            ));
        }
        let canon = path
            .canonicalize()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if !canon.starts_with(canon_root) {
            return Err(format!(
                "asset file `{}` escapes assets root",
                path.display()
            ));
        }
        if meta.is_dir() {
            collect_asset_files(canon_root, &path, out)?;
        } else if meta.is_file() {
            let rel = canon
                .strip_prefix(canon_root)
                .map_err(|err| err.to_string())?;
            let rel_str = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            archive::safe_relative(&rel_str)?;
            let bytes = std::fs::read(&canon).map_err(|err| err.to_string())?;
            out.insert(rel_str, bytes);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::bundle::{BundleDirs, BundleState, LoaderContext, ModuleLoader};
    use crate::host::RidePaths;
    use crate::wasm::{NodeRole, WasmRuntime};

    fn loader_for_test_bundle(
        paths: RidePaths,
        dirs: &BundleDirs,
        name: &str,
        manifest: serde_json::Value,
    ) -> Arc<ModuleLoader> {
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string()).expect("bundle.json");
        let state = BundleState::new(name, "0.2.0");
        state.save(&dirs.state()).expect("state");
        let runtime = WasmRuntime::new().expect("runtime");
        Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths,
            NodeRole::Center,
        )))
    }

    #[test]
    fn peer_manifest_serves_every_enabled_module_wasm_and_assets() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = BundleDirs::new(&paths, "demo-bundle");
        std::fs::create_dir_all(dirs.code().join("assets")).expect("assets dir");

        let wasm_bytes = b"\x00asm\x01\x00\x00\x00demo-mod".to_vec();
        let expected_sha = crate::bundle::sha256_hex(&wasm_bytes);
        std::fs::write(dirs.code().join("demo.wasm"), &wasm_bytes).expect("wasm");
        std::fs::write(dirs.code().join("assets/index.html"), b"<html/>").expect("asset");

        let manifest = serde_json::json!({
            "name": "demo-bundle",
            "version": "0.2.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": "demo-mod",
                "wasm": "demo.wasm",
                "assets": "assets",
                "capabilities": ["ext_http:self"]
            }]
        });
        let loader = loader_for_test_bundle(paths, &dirs, "demo-bundle", manifest);

        let peer_manifest = loader.peer_manifest().expect("peer manifest");
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.bundle, "demo-bundle");
        assert_eq!(entry.manifest.name, "demo-mod");
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert_eq!(entry.wasm_size, wasm_bytes.len() as u64);
        assert!(entry.assets_sha256.is_some());

        let blob = loader
            .peer_blob(&expected_sha)
            .expect("peer_blob")
            .expect("wasm present");
        assert_eq!(blob, wasm_bytes);
    }

    #[test]
    fn oci_cas_serves_assets_tar_gz_without_recompression() {
        use crate::bundle::cas::{BlobCas, OciAssetIndex, OciBlobRef};

        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let cas = BlobCas::new(paths.blob_cache());
        let dirs = BundleDirs::new(&paths, "oci-assets-demo");
        std::fs::create_dir_all(dirs.code().join("ui/demo")).expect("assets dir");
        std::fs::write(dirs.code().join("ui/demo/entry.js"), b"export default 1;").expect("entry");

        let tar_gz_bytes =
            b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x03fake-deterministic-targz".to_vec();
        let assets_sha = crate::bundle::sha256_hex(&tar_gz_bytes);
        cas.write_verified(&assets_sha, &tar_gz_bytes).unwrap();
        let wasm_bytes = b"\x00asm\x01\x00\x00\x00peer".to_vec();
        let wasm_sha = crate::bundle::sha256_hex(&wasm_bytes);
        cas.write_verified(&wasm_sha, &wasm_bytes).unwrap();

        let mut index = OciAssetIndex::default();
        index.asset_layers.insert(
            "ui/demo".into(),
            OciBlobRef {
                sha256: assets_sha.clone(),
                size: tar_gz_bytes.len() as u64,
            },
        );
        index.wasm_blobs.insert(
            "peer.wasm".into(),
            OciBlobRef {
                sha256: wasm_sha,
                size: wasm_bytes.len() as u64,
            },
        );
        index.save(&dirs.code()).unwrap();

        let manifest = serde_json::json!({
            "name": "oci-assets-demo",
            "version": "0.2.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": "oci-assets-mod",
                "wasm": "peer.wasm",
                "assets": "ui/demo"
            }]
        });
        let loader = loader_for_test_bundle(paths, &dirs, "oci-assets-demo", manifest);
        let peer_manifest = loader.peer_manifest().unwrap();
        assert_eq!(peer_manifest.modules.len(), 1);
        assert_eq!(
            peer_manifest.modules[0].assets_sha256.as_deref(),
            Some(assets_sha.as_str())
        );
        assert_eq!(
            peer_manifest.modules[0].assets_size,
            Some(tar_gz_bytes.len() as u64)
        );
        assert_eq!(
            loader.peer_blob(&assets_sha).unwrap().unwrap(),
            tar_gz_bytes
        );
    }

    #[test]
    fn peer_manifest_skips_a_module_the_user_disabled() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = BundleDirs::new(&paths, "two-mods");
        std::fs::create_dir_all(dirs.code()).unwrap();
        for part in ["a", "b"] {
            std::fs::write(
                dirs.code().join(format!("{part}.wasm")),
                b"\x00asm\x01\x00\x00\x00",
            )
            .unwrap();
        }
        let manifest = serde_json::json!({
            "name": "two-mods",
            "version": "0.2.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [
                { "name": "mod-a", "wasm": "a.wasm" },
                { "name": "mod-b", "wasm": "b.wasm" },
            ],
        });
        let loader = loader_for_test_bundle(paths, &dirs, "two-mods", manifest);
        let names = |m: crate::bundle::PeerBundleManifest| -> Vec<String> {
            m.modules.into_iter().map(|e| e.manifest.name).collect()
        };
        assert_eq!(
            names(loader.peer_manifest().unwrap()),
            vec!["mod-a", "mod-b"]
        );

        let mut state = BundleState::load(&dirs.state()).unwrap().unwrap();
        state.disabled_modules = vec!["mod-a".to_string()];
        state.save(&dirs.state()).unwrap();
        loader.bump_generation();

        assert_eq!(names(loader.peer_manifest().unwrap()), vec!["mod-b"]);
    }
}
