//! Client-target bundle manifest generation, content-addressed blob lookup,
//! and guest preparation for thin clients pulling modules from the daemon.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use tar::Builder;

use super::archive;
use super::cas::{BlobCas, OciAssetIndex};
use super::install::ModuleLoader;
use super::{
    BundleDirs, ClientBundleManifest, ClientBundleModuleEntry, bundle_effectively_enabled,
    is_valid_sha256_hex, sha256_hex,
};
use crate::wasm::{BundleManifest, DangerousPermission, ModuleManifest, ModuleTarget};

#[derive(Clone)]
pub(super) struct ClientManifestCache {
    generation: u64,
    manifest: ClientBundleManifest,
    ui_blobs: HashMap<String, Vec<u8>>,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
}

struct ClientBundleSource {
    manifest: BundleManifest,
    code_dir: PathBuf,
    approved: Vec<DangerousPermission>,
    /// Modules the user switched off one by one: never distributed, so
    /// clients unload them exactly as if the bundle had dropped them.
    /// Development overrides carry none — they have no host record.
    disabled_modules: Vec<String>,
    is_override: bool,
}

struct CacheBuildState<'a> {
    cas: &'a BlobCas,
    ui_cache: BTreeMap<PathBuf, Vec<u8>>,
    tui_cache: BTreeMap<PathBuf, (String, u64)>,
    ui_blobs: HashMap<String, Vec<u8>>,
    cas_digests: HashSet<String>,
    blob_paths: HashMap<String, PathBuf>,
}

impl ModuleLoader {
    fn collect_client_sources(&self) -> Result<Vec<ClientBundleSource>, String> {
        let mut out = Vec::new();
        let mut overridden = HashSet::new();
        let override_dirs = self
            .override_dirs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for (name, dir) in override_dirs {
            let path = dir.join(archive::MANIFEST);
            let raw = std::fs::read_to_string(&path)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            let manifest = BundleManifest::parse(&raw)?;
            let approved = manifest.permissions.dangerous.clone();
            overridden.insert(name);
            out.push(ClientBundleSource {
                manifest,
                code_dir: dir,
                approved,
                disabled_modules: Vec::new(),
                is_override: true,
            });
        }
        for state in self.list()? {
            if overridden.contains(&state.name) || !state.enabled || state.last_error.is_some() {
                continue;
            }
            let dirs = BundleDirs::new(&self.context().paths, &state.name);
            if !dirs.code().join(archive::MANIFEST).is_file() {
                continue;
            }
            let Ok(manifest) = self.installed_manifest(&dirs) else {
                continue;
            };
            if !bundle_effectively_enabled(&manifest, &state) {
                continue;
            }
            out.push(ClientBundleSource {
                manifest,
                code_dir: dirs.code(),
                approved: state.approved,
                disabled_modules: state.disabled_modules.clone(),
                is_override: false,
            });
        }
        Ok(out)
    }

    fn build_client_manifest_cache(&self) -> Result<ClientManifestCache, String> {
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
            ui_cache: BTreeMap::new(),
            tui_cache: BTreeMap::new(),
            ui_blobs: HashMap::new(),
            cas_digests: HashSet::new(),
            blob_paths: HashMap::new(),
        };
        let mut modules = Vec::new();
        for src in self.collect_client_sources()? {
            let oci_index = (!src.is_override)
                .then(|| OciAssetIndex::load(&src.code_dir))
                .flatten();
            for module in src.manifest.modules.iter().filter(|m| {
                !src.disabled_modules.contains(&m.name)
                    && (m.target == ModuleTarget::Client || m.ui.is_some() || m.tui.is_some())
            }) {
                if let Some(entry) =
                    build_client_module_entry(&src, module, oci_index.as_ref(), &mut state)?
                {
                    modules.push(entry);
                }
            }
        }
        let cached = ClientManifestCache {
            generation,
            manifest: ClientBundleManifest {
                generation,
                modules,
            },
            ui_blobs: state.ui_blobs,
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

    pub fn client_manifest(&self) -> Result<ClientBundleManifest, String> {
        Ok(self.build_client_manifest_cache()?.manifest)
    }

    pub fn client_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>, String> {
        if !is_valid_sha256_hex(sha256) {
            return Ok(None);
        }
        let cached = self.build_client_manifest_cache()?;
        if let Some(bytes) = cached.ui_blobs.get(sha256) {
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

    pub fn prepare_client_module(
        &self,
        bundle_name: &str,
        manifest: &ModuleManifest,
        approved: &[DangerousPermission],
        bytes: &[u8],
    ) -> Result<Arc<dyn crate::wasm::BusModule>, String> {
        let context = self
            .context()
            .bundle_context(bundle_name, &manifest.name, approved);
        Ok(Arc::new(self.context().runtime.prepare_module(
            manifest.clone(),
            context,
            bytes,
        )?))
    }
}

fn build_client_module_entry(
    src: &ClientBundleSource,
    module: &ModuleManifest,
    oci_index: Option<&OciAssetIndex>,
    state: &mut CacheBuildState<'_>,
) -> Result<Option<ClientBundleModuleEntry>, String> {
    let (sha256, size) = if module.target == ModuleTarget::Client {
        let Some(wasm) = module.wasm.as_deref() else {
            return Ok(None);
        };
        let wasm_rel = archive::safe_relative(wasm)?;
        let wasm_key = wasm_rel.to_string_lossy();
        if let Some(blob_ref) = oci_index
            .as_ref()
            .and_then(|idx| idx.wasm_blobs.get(wasm_key.as_ref()))
            && state
                .cas
                .has_verified(&blob_ref.sha256, Some(blob_ref.size))
        {
            state.cas_digests.insert(blob_ref.sha256.clone());
            (blob_ref.sha256.clone(), blob_ref.size)
        } else {
            let path = src.code_dir.join(wasm);
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            let digest = sha256_hex(&bytes);
            state.blob_paths.entry(digest.clone()).or_insert(path);
            (digest, bytes.len() as u64)
        }
    } else {
        (String::new(), 0)
    };
    let (ui_sha256, ui_size, ui_routes) = if let Some(ui) = module.ui.as_ref() {
        let assets_rel = archive::safe_relative(&ui.normalized_assets())?;
        let assets_key = assets_rel.to_string_lossy();
        if let Some(blob_ref) = oci_index
            .as_ref()
            .and_then(|idx| idx.ui_layers.get(assets_key.as_ref()))
            && state
                .cas
                .has_verified(&blob_ref.sha256, Some(blob_ref.size))
        {
            state.cas_digests.insert(blob_ref.sha256.clone());
            (
                Some(blob_ref.sha256.clone()),
                Some(blob_ref.size),
                ui.routes.clone(),
            )
        } else {
            let assets_dir = src.code_dir.join(&assets_rel);
            let blob = match state.ui_cache.get(&assets_dir) {
                Some(cached) => cached.clone(),
                None => {
                    let packed = pack_ui_tar_gz(&src.code_dir, &assets_dir)?;
                    state.ui_cache.insert(assets_dir, packed.clone());
                    packed
                }
            };
            let digest = sha256_hex(&blob);
            let len = blob.len() as u64;
            state.ui_blobs.entry(digest.clone()).or_insert(blob);
            (Some(digest), Some(len), ui.routes.clone())
        }
    } else {
        (None, None, Vec::new())
    };
    let (
        tui_sha256,
        tui_size,
        tui_routes,
        tui_commands,
        tui_shared_context_topics,
        tui_capabilities,
    ) = if let Some(tui) = module.tui.as_ref() {
        let tui_rel = archive::safe_relative(&tui.normalized_wasm())?;
        let tui_key = tui_rel.to_string_lossy();
        let (digest, len) = if let Some(blob_ref) = oci_index
            .as_ref()
            .and_then(|idx| idx.wasm_blobs.get(tui_key.as_ref()))
            && state
                .cas
                .has_verified(&blob_ref.sha256, Some(blob_ref.size))
        {
            state.cas_digests.insert(blob_ref.sha256.clone());
            (blob_ref.sha256.clone(), blob_ref.size)
        } else {
            let tui_path = src.code_dir.join(&tui_rel);
            let (digest, len) = match state.tui_cache.get(&tui_path) {
                Some(cached) => cached.clone(),
                None => {
                    let bytes = read_confined_file(&src.code_dir, &tui_path)?;
                    let info = (sha256_hex(&bytes), bytes.len() as u64);
                    state.tui_cache.insert(tui_path.clone(), info.clone());
                    info
                }
            };
            state.blob_paths.entry(digest.clone()).or_insert(tui_path);
            (digest, len)
        };
        (
            Some(digest),
            Some(len),
            tui.routes.clone(),
            tui.commands.clone(),
            tui.shared_context_topics.clone(),
            tui.capabilities.clone(),
        )
    } else {
        (None, None, Vec::new(), Vec::new(), Vec::new(), Vec::new())
    };
    let approved = src
        .manifest
        .module_permissions(module, &src.approved)
        .dangerous;
    Ok(Some(ClientBundleModuleEntry {
        bundle: src.manifest.name.clone(),
        version: src.manifest.version.clone(),
        manifest: module.clone(),
        approved,
        sha256,
        size,
        ui_sha256,
        ui_size,
        ui_routes,
        tui_sha256,
        tui_size,
        tui_routes,
        tui_commands,
        tui_shared_context_topics,
        tui_capabilities,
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

pub(super) fn pack_ui_tar_gz(code_dir: &Path, assets_dir: &Path) -> Result<Vec<u8>, String> {
    let canon_root = code_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", code_dir.display()))?;
    let dir_meta = std::fs::symlink_metadata(assets_dir)
        .map_err(|err| format!("{}: {err}", assets_dir.display()))?;
    if dir_meta.file_type().is_symlink() {
        return Err(format!(
            "symlink `{}` is not permitted in ui",
            assets_dir.display()
        ));
    }
    let canon_assets = assets_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", assets_dir.display()))?;
    if !canon_assets.starts_with(&canon_root) || !canon_assets.is_dir() {
        return Err(format!(
            "ui assets `{}` escape bundle root",
            assets_dir.display()
        ));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    collect_ui_files(&canon_assets, &canon_assets, &mut files)?;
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
                .map_err(|err| format!("ui tar.gz write error: {err}"))?;
        }
        let encoder = builder
            .into_inner()
            .map_err(|err| format!("ui tar.gz write error: {err}"))?;
        encoder
            .finish()
            .map_err(|err| format!("ui tar.gz finish error: {err}"))?;
    }
    Ok(gz)
}

fn collect_ui_files(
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
                "symlink `{}` is not permitted in ui",
                path.display()
            ));
        }
        let canon = path
            .canonicalize()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if !canon.starts_with(canon_root) {
            return Err(format!("ui file `{}` escapes ui root", path.display()));
        }
        if meta.is_dir() {
            collect_ui_files(canon_root, &path, out)?;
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
    use crate::wasm::{ModuleTarget, ModuleTuiPresentation, WasmRuntime};

    fn loader_for_test_bundle(
        paths: RidePaths,
        dirs: &BundleDirs,
        name: &str,
        manifest: serde_json::Value,
    ) -> Arc<ModuleLoader> {
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string()).expect("bundle.json");
        let mut state = BundleState::new(name, "0.1.0");
        state.enabled = true;
        state.save(&dirs.state()).expect("state");
        let runtime = WasmRuntime::new().expect("runtime");
        Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths,
            ModuleTarget::Kernel,
        )))
    }

    #[test]
    fn client_manifest_and_blob_serve_tui_wasm_and_metadata() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = BundleDirs::new(&paths, "demo-tui");
        std::fs::create_dir_all(dirs.code().join("tui")).expect("tui dir");

        let tui_bytes = b"\x00asm\x01\x00\x00\x00demo-tui-view".to_vec();
        let expected_sha = crate::bundle::sha256_hex(&tui_bytes);
        std::fs::write(dirs.code().join("tui/view.wasm"), &tui_bytes).expect("tui wasm");

        let manifest = serde_json::json!({
            "name": "demo-tui",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "demo-tui-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "tui": {
                    "wasm": "tui/view.wasm",
                    "routes": [{
                        "path": "/demo",
                        "label": "Demo",
                        "presentation": "modal",
                        "order": 5,
                        "is_default": true
                    }],
                    "commands": [{
                        "id": "demo.open",
                        "label": "Open Demo",
                        "route_path": "/demo",
                        "presentation": "modal",
                        "shortcut_hint": "Ctrl+M"
                    }],
                    "shared_context_topics": ["demo.topic"],
                    "capabilities": ["storage:self"]
                }
            }]
        });
        let loader = loader_for_test_bundle(paths, &dirs, "demo-tui", manifest);

        let client_manifest = loader.client_manifest().expect("client manifest");
        assert_eq!(client_manifest.modules.len(), 1);
        let entry = &client_manifest.modules[0];
        assert_eq!(entry.bundle, "demo-tui");
        assert_eq!(entry.manifest.name, "demo-tui-mod");
        assert_eq!(entry.sha256, "");
        assert_eq!(entry.size, 0);
        assert_eq!(entry.tui_sha256.as_deref(), Some(expected_sha.as_str()));
        assert_eq!(entry.tui_size, Some(tui_bytes.len() as u64));
        assert_eq!(entry.tui_routes.len(), 1);
        assert_eq!(entry.tui_routes[0].path, "/demo");
        assert_eq!(
            entry.tui_routes[0].presentation,
            ModuleTuiPresentation::Modal
        );
        assert_eq!(entry.tui_commands.len(), 1);
        assert_eq!(entry.tui_commands[0].id, "demo.open");
        assert_eq!(entry.tui_shared_context_topics, vec!["demo.topic"]);
        assert_eq!(entry.tui_capabilities, vec!["storage:self"]);

        let blob = loader
            .client_blob(&expected_sha)
            .expect("client_blob succeeds")
            .expect("tui blob present");
        assert_eq!(blob, tui_bytes);
    }

    #[test]
    fn oci_cas_serves_ui_tar_gz_without_recompression() {
        use crate::bundle::cas::{BlobCas, OciAssetIndex, OciBlobRef};

        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let cas = BlobCas::new(paths.blob_cache());
        let dirs = BundleDirs::new(&paths, "oci-ui-demo");
        std::fs::create_dir_all(dirs.code().join("ui/demo")).expect("ui dir");
        std::fs::write(dirs.code().join("ui/demo/entry.js"), b"export default 1;").expect("entry");

        let tar_gz_bytes =
            b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x03fake-deterministic-targz".to_vec();
        let ui_sha = crate::bundle::sha256_hex(&tar_gz_bytes);
        cas.write_verified(&ui_sha, &tar_gz_bytes)
            .expect("cas write");
        let client_wasm = b"\x00asm\x01\x00\x00\x00client".to_vec();
        let wasm_sha = crate::bundle::sha256_hex(&client_wasm);
        cas.write_verified(&wasm_sha, &client_wasm)
            .expect("cas write wasm");

        let mut index = OciAssetIndex::default();
        index.ui_layers.insert(
            "ui/demo".into(),
            OciBlobRef {
                sha256: ui_sha.clone(),
                size: tar_gz_bytes.len() as u64,
            },
        );
        index.wasm_blobs.insert(
            "client.wasm".into(),
            OciBlobRef {
                sha256: wasm_sha.clone(),
                size: client_wasm.len() as u64,
            },
        );
        index.save(&dirs.code()).expect("save asset index");

        let manifest = serde_json::json!({
            "name": "oci-ui-demo",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "oci-ui-mod",
                "version": "0.1.0",
                "target": "client",
                "phase": "extension",
                "wasm": "client.wasm",
                "ui": {
                    "mode": "esm",
                    "entry": "ui/demo/entry.js",
                    "assets": "ui/demo",
                    "routes": [{
                        "path": "/demo",
                        "title": "Demo",
                        "placement": "sidebar"
                    }]
                }
            }]
        });
        let loader = loader_for_test_bundle(paths, &dirs, "oci-ui-demo", manifest);
        let client_manifest = loader.client_manifest().expect("client manifest");
        assert_eq!(client_manifest.modules.len(), 1);
        assert_eq!(
            client_manifest.modules[0].ui_sha256.as_deref(),
            Some(ui_sha.as_str())
        );
        assert_eq!(
            client_manifest.modules[0].ui_size,
            Some(tar_gz_bytes.len() as u64)
        );

        let served = loader
            .client_blob(&ui_sha)
            .expect("client_blob succeeds")
            .expect("ui blob present");
        assert_eq!(served, tar_gz_bytes);
    }

    #[test]
    fn client_manifest_skips_a_module_the_user_disabled() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let dirs = BundleDirs::new(&paths, "two-ui");
        for part in ["a", "b"] {
            std::fs::create_dir_all(dirs.code().join(format!("ui/{part}"))).expect("ui dir");
            std::fs::write(
                dirs.code().join(format!("ui/{part}/entry.js")),
                b"export default 1;",
            )
            .expect("entry");
        }
        let module = |name: &str, part: &str| {
            serde_json::json!({
                "name": name,
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": {
                    "mode": "esm",
                    "entry": format!("ui/{part}/entry.js"),
                    "assets": format!("ui/{part}"),
                    "routes": [{ "path": "/demo", "title": "Demo", "placement": "sidebar" }],
                },
            })
        };
        let manifest = serde_json::json!({
            "name": "two-ui",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [module("ui-a", "a"), module("ui-b", "b")],
        });
        let loader = loader_for_test_bundle(paths.clone(), &dirs, "two-ui", manifest);

        let client_manifest = loader.client_manifest().expect("client manifest");
        let names: Vec<&str> = client_manifest
            .modules
            .iter()
            .map(|entry| entry.manifest.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["ui-a", "ui-b"],
            "both modules start distributed"
        );

        let mut state = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        state.disabled_modules = vec!["ui-a".to_string()];
        state.save(&dirs.state()).expect("state saves");
        // What set_module_enabled does after writing the record: the cached
        // manifest is dropped and rebuilt without the disabled module.
        loader.bump_generation();

        let client_manifest = loader.client_manifest().expect("client manifest");
        let names: Vec<&str> = client_manifest
            .modules
            .iter()
            .map(|entry| entry.manifest.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["ui-b"],
            "the disabled module is not distributed; its sibling is untouched"
        );
    }
}
