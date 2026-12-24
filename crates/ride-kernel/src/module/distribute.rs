//! Peer-synced module manifest generation, content-addressed `.wasm` blob lookup,
//! live module assets root resolution for per-module origins (`<storage_key>.*`),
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
use super::state::ModuleState;
use super::{
    ModuleDirs, PeerModuleEntry, PeerModuleManifest, is_valid_sha256_hex,
    module_approved_permissions, sha256_hex,
};
use crate::wasm::{DangerousPermission, ModuleManifest, NodeRole};

pub(super) struct PeerManifestCache {
    generation: u64,
    manifest: PeerModuleManifest,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
    assets_blobs: HashMap<String, Vec<u8>>,
    assets_roots: HashMap<String, PathBuf>,
}

struct PeerModuleSource {
    manifest: ModuleManifest,
    code_dir: PathBuf,
    state: ModuleState,
    central_web_enabled: bool,
}

struct CacheBuildState<'a> {
    loader: &'a ModuleLoader,
    cas: &'a BlobCas,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
    assets_blobs: HashMap<String, Vec<u8>>,
    assets_roots: HashMap<String, PathBuf>,
}

impl ModuleLoader {
    /// Resolves a module's on-disk assets directory and deterministic content
    /// fingerprint (`sha256` hex) for either OCI-installed modules (unpacked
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
        let states = self.list()?;
        let mut records: Vec<(ModuleState, Option<ModuleManifest>, PathBuf)> =
            Vec::with_capacity(states.len());
        for state in states {
            let dirs = ModuleDirs::new(&self.context().paths, &state.id);
            let manifest = dirs
                .code()
                .join(archive::MANIFEST)
                .is_file()
                .then(|| self.installed_manifest(&dirs).ok())
                .flatten();
            records.push((state, manifest, dirs.code()));
        }
        let plan_refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
            records.iter().map(|(s, m, _)| (s, m.as_ref())).collect();
        let plan = super::deps::compute_dependency_plan(&plan_refs);
        let mut by_id: HashMap<String, (ModuleState, ModuleManifest, PathBuf)> = records
            .into_iter()
            .filter_map(|(s, m, code)| m.map(|m| (s.id.clone(), (s, m, code))))
            .collect();

        let mut out = Vec::new();
        for id in plan.start_order {
            if !plan.active_ids.contains(&id) {
                continue;
            }
            let Some((state, manifest, code_dir)) = by_id.remove(&id) else {
                continue;
            };
            let central_web_enabled = self.is_central_web_enabled(&manifest.id);
            let is_peer = manifest.wasm.is_some() && manifest.supports_role(NodeRole::Peer);
            if !is_peer && !central_web_enabled && manifest.normalized_assets().is_none() {
                continue;
            }
            out.push(PeerModuleSource {
                manifest,
                code_dir,
                state,
                central_web_enabled,
            });
        }
        Ok(out)
    }

    fn build_peer_manifest_cache(&self) -> Result<Arc<PeerManifestCache>, String> {
        let generation = self.generation();
        if let Some(cached) = self
            .manifest_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| c.generation == generation)
        {
            return Ok(Arc::clone(cached));
        }
        let cas = BlobCas::new(self.context().paths.blob_cache());
        let mut state = CacheBuildState {
            loader: self,
            cas: &cas,
            cas_digests: HashSet::new(),
            blob_paths: HashMap::new(),
            assets_blobs: HashMap::new(),
            assets_roots: HashMap::new(),
        };
        let mut modules = Vec::new();
        for src in self.collect_peer_sources()? {
            let oci_index = OciAssetIndex::load(&src.code_dir);
            if let Some(entry) = build_peer_module_entry(&src, oci_index.as_ref(), &mut state)? {
                modules.push(entry);
            }
        }
        let cached = Arc::new(PeerManifestCache {
            generation,
            manifest: PeerModuleManifest {
                generation,
                modules,
            },
            cas_digests: state.cas_digests,
            blob_paths: state.blob_paths,
            assets_blobs: state.assets_blobs,
            assets_roots: state.assets_roots,
        });
        if self.generation() == generation {
            *self
                .manifest_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cached));
        }
        Ok(cached)
    }

    pub fn peer_manifest(&self) -> Result<PeerModuleManifest, String> {
        Ok(self.build_peer_manifest_cache()?.manifest.clone())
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
        if let Some(bytes) = cached.assets_blobs.get(sha256)
            && sha256_hex(bytes) == sha256
        {
            return Ok(Some(bytes.clone()));
        }
        Ok(None)
    }

    /// Returns the on-disk static assets root for an enabled module,
    /// served directly on the module's subdomain origin (`<storage_key>.*`).
    pub fn peer_assets_root(&self, module_storage_key: &str) -> Result<Option<PathBuf>, String> {
        let cached = self.build_peer_manifest_cache()?;
        Ok(cached.assets_roots.get(module_storage_key).cloned())
    }

    pub fn prepare_peer_module<F>(
        &self,
        manifest: &ModuleManifest,
        approved: &[DangerousPermission],
        assets_root: Option<&Path>,
        wasm_sha256: &str,
        load_bytes: F,
    ) -> Result<Arc<dyn crate::wasm::BusModule>, String>
    where
        F: FnOnce() -> Result<Vec<u8>, String>,
    {
        let effective = manifest.effective_permissions(approved);
        let context = self.context().module_context(
            &manifest.id,
            assets_root.map(Path::to_path_buf),
            &effective.dangerous,
        );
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
) -> Result<Option<PeerModuleEntry>, String> {
    let module = &src.manifest;
    let sk = storage_key(&module.id);
    let resolved_assets =
        state
            .loader
            .resolve_module_assets_root(&src.code_dir, module, oci_index)?;
    if let Some((assets_root, _)) = &resolved_assets {
        state.assets_roots.insert(sk.clone(), assets_root.clone());
    }

    let peer_wasm = module
        .wasm
        .as_deref()
        .filter(|_| module.supports_role(NodeRole::Peer));
    if peer_wasm.is_none() && !src.central_web_enabled {
        return Ok(None);
    }

    let (wasm_sha256, wasm_size) = if let Some(wasm) = peer_wasm {
        let wasm_rel = archive::safe_relative(wasm)?;
        if let Some(blob_ref) = oci_index.as_ref().and_then(|idx| idx.wasm_blob.as_ref())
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
        }
    } else {
        (String::new(), 0)
    };

    let (assets_sha256, assets_size) = if peer_wasm.is_some() {
        resolve_peer_assets_blob(src, oci_index, resolved_assets.as_ref(), state)?
    } else {
        (resolved_assets.map(|(_, sha)| sha), 0)
    };

    let approved = module_approved_permissions(module, &src.state);
    Ok(Some(PeerModuleEntry {
        id: module.id.clone(),
        storage_key: sk,
        version: module.version.clone(),
        manifest: module.clone(),
        approved,
        wasm_sha256,
        wasm_size,
        assets_sha256,
        assets_size,
        central_web_enabled: src.central_web_enabled,
    }))
}

fn resolve_peer_assets_blob(
    src: &PeerModuleSource,
    oci_index: Option<&OciAssetIndex>,
    resolved_assets: Option<&(PathBuf, String)>,
    state: &mut CacheBuildState<'_>,
) -> Result<(Option<String>, u64), String> {
    let Some((assets_root, _)) = resolved_assets else {
        return Ok((None, 0));
    };
    if let Some(blob) = oci_index.and_then(|idx| idx.assets_layer.as_ref())
        && state.cas.has_blob(&blob.sha256, Some(blob.size))
    {
        state.cas_digests.insert(blob.sha256.clone());
        return Ok((Some(blob.sha256.clone()), blob.size));
    }
    let confinement_root = if assets_root.starts_with(&src.code_dir) {
        src.code_dir.as_path()
    } else {
        assets_root.as_path()
    };
    let packed = pack_assets_tar_gz(confinement_root, assets_root)?;
    let size = packed.len() as u64;
    let digest = sha256_hex(&packed);
    state.assets_blobs.entry(digest.clone()).or_insert(packed);
    Ok((Some(digest), size))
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
            "assets `{}` escape module root",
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
            "symlink `{}` is not permitted in module",
            target.display()
        ));
    }
    let canon_target = target
        .canonicalize()
        .map_err(|err| format!("{}: {err}", target.display()))?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err(format!(
            "module file `{}` escapes module root",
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

    use crate::host::RidePaths;
    use crate::module::{LoaderContext, ModuleDirs, ModuleLoader, ModuleState};
    use crate::wasm::{NodeRole, WasmRuntime};

    fn loader_for_test_module(
        paths: RidePaths,
        dirs: &ModuleDirs,
        id: &str,
        manifest: serde_json::Value,
    ) -> Arc<ModuleLoader> {
        std::fs::write(dirs.code().join("module.json"), manifest.to_string()).expect("module.json");
        let state = ModuleState::new(id, "0.2.0");
        state.save(&dirs.state()).expect("state");
        let runtime = WasmRuntime::new().expect("runtime");
        Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths,
            NodeRole::Central,
        )))
    }

    #[test]
    fn peer_manifest_exposes_wasm_and_assets_blobs_and_live_assets_root() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = ModuleDirs::new(&paths, "local/demo-mod");
        std::fs::create_dir_all(dirs.code().join("assets")).expect("assets dir");

        let wasm_bytes = b"\x00asm\x01\x00\x00\x00demo-mod".to_vec();
        let expected_sha = crate::module::sha256_hex(&wasm_bytes);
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
        let loader = loader_for_test_module(paths, &dirs, "local/demo-mod", manifest);

        let peer_manifest = loader.peer_manifest().expect("peer manifest");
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
            let dirs = ModuleDirs::new(&paths, id);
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
            let mut state = ModuleState::new(id, "0.2.0");
            state.disabled = disabled;
            state.save(&dirs.state()).unwrap();
        }
        let runtime = WasmRuntime::new().expect("runtime");
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths.clone(),
            NodeRole::Central,
        )));
        let ids = |m: crate::module::PeerModuleManifest| -> Vec<String> {
            let mut out: Vec<String> = m.modules.into_iter().map(|e| e.id).collect();
            out.sort();
            out
        };
        assert_eq!(
            ids(loader.peer_manifest().unwrap()),
            vec!["local/mod-a", "local/mod-b"]
        );
        let sk_a = crate::module::storage_key("local/mod-a");
        assert!(loader.peer_assets_root(&sk_a).unwrap().is_some());

        let dirs_a = ModuleDirs::new(&paths, "local/mod-a");
        let mut state_a = ModuleState::load(&dirs_a.state()).unwrap().unwrap();
        state_a.disabled = true;
        state_a.save(&dirs_a.state()).unwrap();
        loader.bump_generation();

        assert_eq!(ids(loader.peer_manifest().unwrap()), vec!["local/mod-b"]);
        assert!(loader.peer_assets_root(&sk_a).unwrap().is_none());
    }

    #[test]
    fn peer_manifest_skips_central_only_modules_and_central_skips_peer_only_mount() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        for (id, roles) in [
            ("local/central-only", Some(vec!["central"])),
            ("local/peer-only", Some(vec!["peer"])),
            ("local/iso", None),
        ] {
            let dirs = ModuleDirs::new(&paths, id);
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
            ModuleState::new(id, "0.2.0").save(&dirs.state()).unwrap();
        }
        let runtime = WasmRuntime::with_cache_dir(paths.cwasm_cache()).expect("runtime");
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths.clone(),
            NodeRole::Central,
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

        let orch = crate::wasm::Orchestrator::for_role(NodeRole::Central);
        let err = loader
            .mount_installed(&orch)
            .expect_err("invalid central/iso wasm fails");
        assert!(!err.contains("local/peer-only"), "peer-only skipped: {err}");
        assert!(
            err.contains("local/central-only"),
            "central-only tried: {err}"
        );
        assert!(err.contains("local/iso"), "isomorphic tried: {err}");
    }

    #[test]
    fn peer_manifest_packs_unpacked_oci_assets_cache_when_cas_blob_is_evicted() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = ModuleDirs::new(&paths, "local/oci-evicted");
        std::fs::create_dir_all(dirs.code().join("ui")).unwrap();
        let wasm_bytes = b"\x00asm\x01\x00\x00\x00oci".to_vec();
        std::fs::write(dirs.code().join("mod.wasm"), &wasm_bytes).unwrap();
        std::fs::write(dirs.code().join("ui/index.html"), b"<html>evicted</html>").unwrap();

        let packed_orig =
            super::pack_assets_tar_gz(&dirs.code(), &dirs.code().join("ui")).expect("pack");
        let assets_sha = crate::module::sha256_hex(&packed_orig);
        let unpacked_root = paths.root().join("blobs").join("assets");
        crate::module::cache::write_cached_assets(&unpacked_root, &assets_sha, &packed_orig)
            .expect("unpack to central blobs/assets cache");

        // Write .oci-assets.json referencing the assets layer without placing it in blob_cache CAS.
        let index = crate::module::cas::OciAssetIndex {
            wasm_blob: None,
            assets_prefix: Some("ui".into()),
            assets_layer: Some(crate::module::cas::OciBlobRef {
                sha256: assets_sha.clone(),
                size: packed_orig.len() as u64,
            }),
        };
        index.save(&dirs.code()).expect("save oci index");

        let manifest = serde_json::json!({
            "id": "local/oci-evicted",
            "version": "0.2.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "wasm": "mod.wasm",
            "assets": "ui",
        });
        let loader = loader_for_test_module(paths, &dirs, "local/oci-evicted", manifest);

        let peer_manifest = loader.peer_manifest().expect("peer manifest succeeds");
        let entry = &peer_manifest.modules[0];
        let sha = entry
            .assets_sha256
            .as_deref()
            .expect("assets_sha256 populated");
        let blob = loader
            .peer_blob(sha)
            .expect("peer_blob ok")
            .expect("repacked assets tar.gz present");
        assert_eq!(crate::module::sha256_hex(&blob), sha);
    }
}
