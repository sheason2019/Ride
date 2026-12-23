//! Peer-synced bundle manifest generation, content-addressed `.wasm` blob lookup,
//! live module assets root resolution for HTTP `/mods/{ticket}/{storage_key}/*`,
//! and guest preparation for peer nodes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use tar::Builder;

use super::archive;
use super::cache::{assets_cache_dir, has_cached_assets, write_cached_assets};
use super::cas::{BlobCas, OciAssetIndex};
use super::identity::storage_key;
use super::install::ModuleLoader;
use super::state::BundleState;
use super::{
    BundleDirs, PeerBundleManifest, PeerBundleModuleEntry, is_valid_sha256_hex,
    module_approved_permissions, module_effectively_enabled, sha256_hex,
};
use crate::wasm::{DangerousPermission, ModuleManifest, NodeRole};

#[derive(Clone)]
pub(super) struct PeerManifestCache {
    generation: u64,
    manifest: PeerBundleManifest,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
    assets_roots: HashMap<String, PathBuf>,
}

struct PeerModuleSource {
    manifest: ModuleManifest,
    code_dir: PathBuf,
    state: BundleState,
}

struct CacheBuildState<'a> {
    loader: &'a ModuleLoader,
    cas: &'a BlobCas,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
    assets_roots: HashMap<String, PathBuf>,
}

impl ModuleLoader {
    /// Resolves a module's on-disk assets directory and deterministic content
    /// fingerprint (`sha256` hex) for either OCI-installed bundles (unpacked
    /// once into `<home>/blobs/assets/<sha256>/`) or plain directory installs
    /// (`<code>/<assets>`).
    pub(super) fn resolve_module_assets_root(
        &self,
        code_dir: &Path,
        module: &ModuleManifest,
        oci_index: Option<&OciAssetIndex>,
    ) -> Result<Option<(PathBuf, String)>, String> {
        let Some(assets_str) = module.normalized_assets() else {
            return Ok(None);
        };
        if let Some(blob) = oci_index.and_then(|idx| idx.assets_layer.as_ref()) {
            let root = self.context().paths.root().join("blobs").join("assets");
            if let Some(dir) = assets_cache_dir(&root, &blob.sha256)
                && has_cached_assets(&root, &blob.sha256)
            {
                return Ok(Some((dir, blob.sha256.clone())));
            }
            if let Some(bytes) =
                BlobCas::new(self.context().paths.blob_cache()).read_verified(&blob.sha256)?
            {
                let dir = write_cached_assets(&root, &blob.sha256, &bytes)?;
                return Ok(Some((dir, blob.sha256.clone())));
            }
        }
        let assets_rel = archive::safe_relative(&assets_str)?;
        let assets_dir = code_dir.join(&assets_rel);
        if !assets_dir.is_dir() {
            return Ok(None);
        }
        let (canon_assets, digest) = hash_confined_assets_dir(code_dir, &assets_dir)?;
        Ok(Some((canon_assets, digest)))
    }

    fn collect_peer_sources(&self) -> Result<Vec<PeerModuleSource>, String> {
        let mut out = Vec::new();
        for state in self.list()? {
            if state.last_error.is_some() {
                continue;
            }
            let dirs = BundleDirs::new(&self.context().paths, &state.id);
            if !dirs.code().join(archive::MANIFEST).is_file() {
                continue;
            }
            let Ok(manifest) = self.installed_manifest(&dirs) else {
                continue;
            };
            if manifest.wasm.is_none()
                || !module_effectively_enabled(&manifest, &state)
                || !manifest.supports_role(NodeRole::Peer)
            {
                continue;
            }
            out.push(PeerModuleSource {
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
            loader: self,
            cas: &cas,
            cas_digests: HashSet::new(),
            blob_paths: HashMap::new(),
            assets_roots: HashMap::new(),
        };
        let mut modules = Vec::new();
        for src in self.collect_peer_sources()? {
            let oci_index = OciAssetIndex::load(&src.code_dir);
            if let Some(entry) = build_peer_module_entry(&src, oci_index.as_ref(), &mut state)? {
                modules.push(entry);
            }
        }
        let cached = PeerManifestCache {
            generation,
            manifest: PeerBundleManifest {
                generation,
                asset_ticket: self.context().asset_ticket.clone(),
                modules,
            },
            cas_digests: state.cas_digests,
            blob_paths: state.blob_paths,
            assets_roots: state.assets_roots,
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

    /// Returns the raw `.wasm` bytes for a peer module blob served by HTTP `GET /blobs/{sha256}`.
    pub fn peer_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>, String> {
        if !is_valid_sha256_hex(sha256) {
            return Ok(None);
        }
        let cached = self.build_peer_manifest_cache()?;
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

    /// Returns the on-disk static assets root for an enabled peer module,
    /// served directly by HTTP `GET /mods/{ticket}/{storage_key}/*`.
    pub fn peer_assets_root(&self, module_storage_key: &str) -> Result<Option<PathBuf>, String> {
        let cached = self.build_peer_manifest_cache()?;
        Ok(cached.assets_roots.get(module_storage_key).cloned())
    }

    pub fn prepare_peer_module<F>(
        &self,
        manifest: &ModuleManifest,
        approved: &[DangerousPermission],
        wasm_sha256: &str,
        load_bytes: F,
    ) -> Result<Arc<dyn crate::wasm::BusModule>, String>
    where
        F: FnOnce() -> Result<Vec<u8>, String>,
    {
        let effective = manifest.effective_permissions(approved);
        let context = self
            .context()
            .bundle_context(&manifest.id, None, &effective.dangerous);
        Ok(Arc::new(self.context().runtime.prepare_module_cached(
            manifest.clone(),
            context,
            wasm_sha256,
            load_bytes,
        )?))
    }
}

fn build_peer_module_entry(
    src: &PeerModuleSource,
    oci_index: Option<&OciAssetIndex>,
    state: &mut CacheBuildState<'_>,
) -> Result<Option<PeerBundleModuleEntry>, String> {
    let module = &src.manifest;
    let Some(wasm) = module.wasm.as_deref() else {
        return Ok(None);
    };
    let wasm_rel = archive::safe_relative(wasm)?;
    let (wasm_sha256, wasm_size) = if let Some(blob_ref) =
        oci_index.as_ref().and_then(|idx| idx.wasm_blob.as_ref())
        && state.cas.has_blob(&blob_ref.sha256, Some(blob_ref.size))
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
    let sk = storage_key(&module.id);
    let assets_sha256 = if let Some((assets_root, digest)) = state
        .loader
        .resolve_module_assets_root(&src.code_dir, module, oci_index)?
    {
        state.assets_roots.insert(sk.clone(), assets_root);
        Some(digest)
    } else {
        None
    };
    let approved = module_approved_permissions(module, &src.state);
    Ok(Some(PeerBundleModuleEntry {
        id: module.id.clone(),
        storage_key: sk,
        version: module.version.clone(),
        manifest: module.clone(),
        approved,
        wasm_sha256,
        wasm_size,
        assets_sha256,
    }))
}

fn collect_confined_assets(
    code_dir: &Path,
    assets_dir: &Path,
) -> Result<(PathBuf, BTreeMap<String, Vec<u8>>), String> {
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
    Ok((canon_assets, files))
}

fn hash_confined_assets_dir(
    code_dir: &Path,
    assets_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let (canon_assets, files) = collect_confined_assets(code_dir, assets_dir)?;
    let mut hasher = Sha256::new();
    for (rel, bytes) in &files {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok((canon_assets, hex))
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

pub(crate) fn pack_assets_tar_gz(code_dir: &Path, assets_dir: &Path) -> Result<Vec<u8>, String> {
    let (_canon_assets, files) = collect_confined_assets(code_dir, assets_dir)?;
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
        id: &str,
        manifest: serde_json::Value,
    ) -> Arc<ModuleLoader> {
        std::fs::write(dirs.code().join("module.json"), manifest.to_string()).expect("module.json");
        let state = BundleState::new(id, "0.2.0");
        state.save(&dirs.state()).expect("state");
        let runtime = WasmRuntime::new().expect("runtime");
        Arc::new(ModuleLoader::new(
            LoaderContext::new(runtime, paths, NodeRole::Center).with_asset_ticket("test-ticket"),
        ))
    }

    #[test]
    fn peer_manifest_exposes_wasm_blob_and_live_assets_root_without_packing_tar_gz() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = BundleDirs::new(&paths, "local/demo-mod");
        std::fs::create_dir_all(dirs.code().join("assets")).expect("assets dir");

        let wasm_bytes = b"\x00asm\x01\x00\x00\x00demo-mod".to_vec();
        let expected_sha = crate::bundle::sha256_hex(&wasm_bytes);
        std::fs::write(dirs.code().join("demo.wasm"), &wasm_bytes).expect("wasm");
        std::fs::write(dirs.code().join("assets/index.html"), b"<html/>").expect("asset");

        let manifest = serde_json::json!({
            "id": "local/demo-mod",
            "version": "0.2.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "wasm": "demo.wasm",
            "assets": "assets",
            "capabilities": []
        });
        let loader = loader_for_test_bundle(paths, &dirs, "local/demo-mod", manifest);

        let peer_manifest = loader.peer_manifest().expect("peer manifest");
        assert_eq!(peer_manifest.asset_ticket, "test-ticket");
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.id, "local/demo-mod");
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert_eq!(entry.wasm_size, wasm_bytes.len() as u64);
        assert!(entry.assets_sha256.is_some());

        let blob = loader
            .peer_blob(&expected_sha)
            .expect("peer_blob")
            .expect("wasm present");
        assert_eq!(blob, wasm_bytes);

        let root = loader
            .peer_assets_root(&entry.storage_key)
            .expect("peer_assets_root ok")
            .expect("assets root present");
        assert!(root.join("index.html").is_file());
    }

    #[test]
    fn peer_manifest_skips_a_module_the_user_disabled() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        for (id, disabled) in [("local/mod-a", false), ("local/mod-b", false)] {
            let dirs = BundleDirs::new(&paths, id);
            std::fs::create_dir_all(dirs.code().join("ui")).unwrap();
            std::fs::write(dirs.code().join("mod.wasm"), b"\x00asm\x01\x00\x00\x00").unwrap();
            std::fs::write(dirs.code().join("ui/index.html"), b"<html/>").unwrap();
            let manifest = serde_json::json!({
                "id": id,
                "version": "0.2.0",
                "protocol": crate::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm",
                "assets": "ui",
            });
            std::fs::write(dirs.code().join("module.json"), manifest.to_string()).unwrap();
            let mut state = BundleState::new(id, "0.2.0");
            state.disabled = disabled;
            state.save(&dirs.state()).unwrap();
        }
        let runtime = WasmRuntime::new().expect("runtime");
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths.clone(),
            NodeRole::Center,
        )));
        let ids = |m: crate::bundle::PeerBundleManifest| -> Vec<String> {
            let mut out: Vec<String> = m.modules.into_iter().map(|e| e.id).collect();
            out.sort();
            out
        };
        assert_eq!(
            ids(loader.peer_manifest().unwrap()),
            vec!["local/mod-a", "local/mod-b"]
        );
        let sk_a = crate::bundle::storage_key("local/mod-a");
        assert!(loader.peer_assets_root(&sk_a).unwrap().is_some());

        let dirs_a = BundleDirs::new(&paths, "local/mod-a");
        let mut state_a = BundleState::load(&dirs_a.state()).unwrap().unwrap();
        state_a.disabled = true;
        state_a.save(&dirs_a.state()).unwrap();
        loader.bump_generation();

        assert_eq!(ids(loader.peer_manifest().unwrap()), vec!["local/mod-b"]);
        assert!(loader.peer_assets_root(&sk_a).unwrap().is_none());
    }

    #[test]
    fn peer_manifest_skips_center_only_modules_and_center_skips_peer_only_mount() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        for (id, roles) in [
            ("local/center-only", Some(vec!["center"])),
            ("local/peer-only", Some(vec!["peer"])),
            ("local/iso", None),
        ] {
            let dirs = BundleDirs::new(&paths, id);
            std::fs::create_dir_all(dirs.code()).unwrap();
            std::fs::write(dirs.code().join("mod.wasm"), b"invalid-wasm-not-compiled").unwrap();
            let mut manifest = serde_json::json!({
                "id": id,
                "version": "0.2.0",
                "protocol": crate::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm",
            });
            if let Some(r) = roles {
                manifest["roles"] = serde_json::json!(r);
            }
            std::fs::write(dirs.code().join("module.json"), manifest.to_string()).unwrap();
            BundleState::new(id, "0.2.0").save(&dirs.state()).unwrap();
        }
        let runtime = WasmRuntime::with_cache_dir(paths.cwasm_cache()).expect("runtime");
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths.clone(),
            NodeRole::Center,
        )));
        let mut peer_ids: Vec<String> = loader
            .peer_manifest()
            .unwrap()
            .modules
            .into_iter()
            .map(|e| e.id)
            .collect();
        peer_ids.sort();
        assert_eq!(peer_ids, vec!["local/iso", "local/peer-only"]);

        let orch = crate::wasm::Orchestrator::for_role(NodeRole::Center);
        let err = loader
            .mount_installed(&orch)
            .expect_err("invalid center/iso wasm fails");
        assert!(!err.contains("local/peer-only"), "peer-only skipped: {err}");
        assert!(
            err.contains("local/center-only"),
            "center-only tried: {err}"
        );
        assert!(err.contains("local/iso"), "isomorphic tried: {err}");
    }
}
