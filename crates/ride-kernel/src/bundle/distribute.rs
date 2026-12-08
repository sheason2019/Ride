//! Client-target bundle manifest generation, content-addressed blob lookup,
//! and guest preparation for thin clients pulling modules from the daemon.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zip::write::SimpleFileOptions;

use super::archive;
use super::install::ModuleLoader;
use super::{
    BundleDirs, ClientBundleManifest, ClientBundleModuleEntry, is_valid_sha256_hex,
    pending_permissions, sha256_hex,
};
use crate::wasm::{BundleManifest, DangerousPermission, ModuleManifest, ModuleTarget};

impl ModuleLoader {
    fn collect_client_sources(
        &self,
    ) -> Result<Vec<(BundleManifest, PathBuf, Vec<DangerousPermission>)>, String> {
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
            out.push((manifest, dir, approved));
        }
        for state in self.list()? {
            if overridden.contains(&state.name) || !state.enabled {
                continue;
            }
            let dirs = BundleDirs::new(&self.context().paths, &state.name);
            if !dirs.code().join(archive::MANIFEST).is_file() {
                continue;
            }
            let manifest = self.installed_manifest(&dirs)?;
            if !pending_permissions(&manifest.permissions, &state.approved).is_empty() {
                continue;
            }
            out.push((manifest, dirs.code(), state.approved));
        }
        Ok(out)
    }

    pub fn client_manifest(&self) -> Result<ClientBundleManifest, String> {
        let mut modules = Vec::new();
        let mut ui_cache: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        let mut tui_cache: BTreeMap<PathBuf, (String, u64)> = BTreeMap::new();
        for (manifest, code_dir, bundle_approved) in self.collect_client_sources()? {
            for module in manifest
                .modules
                .iter()
                .filter(|m| m.target == ModuleTarget::Client || m.ui.is_some() || m.tui.is_some())
            {
                let (sha256, size) = if module.target == ModuleTarget::Client {
                    let Some(wasm) = module.wasm.as_deref() else {
                        continue;
                    };
                    let path = code_dir.join(wasm);
                    let bytes =
                        std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
                    (sha256_hex(&bytes), bytes.len() as u64)
                } else {
                    (String::new(), 0)
                };
                let (ui_sha256, ui_size, ui_routes) = if let Some(ui) = module.ui.as_ref() {
                    let assets_rel = archive::safe_relative(&ui.normalized_assets())?;
                    let assets_dir = code_dir.join(&assets_rel);
                    let blob = match ui_cache.get(&assets_dir) {
                        Some(cached) => cached.clone(),
                        None => {
                            let packed = pack_ui_blob(&code_dir, &assets_dir)?;
                            ui_cache.insert(assets_dir, packed.clone());
                            packed
                        }
                    };
                    (
                        Some(sha256_hex(&blob)),
                        Some(blob.len() as u64),
                        ui.routes.clone(),
                    )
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
                    let tui_path = code_dir.join(&tui_rel);
                    let (digest, len) = match tui_cache.get(&tui_path) {
                        Some(cached) => cached.clone(),
                        None => {
                            let bytes = read_confined_file(&code_dir, &tui_path)?;
                            let info = (sha256_hex(&bytes), bytes.len() as u64);
                            tui_cache.insert(tui_path, info.clone());
                            info
                        }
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
                let approved = manifest
                    .module_permissions(module, &bundle_approved)
                    .dangerous;
                modules.push(ClientBundleModuleEntry {
                    bundle: manifest.name.clone(),
                    version: manifest.version.clone(),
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
                });
            }
        }
        Ok(ClientBundleManifest { modules })
    }

    pub fn client_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>, String> {
        if !is_valid_sha256_hex(sha256) {
            return Ok(None);
        }
        let mut seen = HashSet::new();
        for (manifest, code_dir, _) in self.collect_client_sources()? {
            for module in manifest
                .modules
                .iter()
                .filter(|m| m.target == ModuleTarget::Client || m.ui.is_some() || m.tui.is_some())
            {
                if module.target == ModuleTarget::Client
                    && let Some(wasm) = module.wasm.as_deref()
                {
                    let path = code_dir.join(wasm);
                    if seen.insert(path.clone()) {
                        let bytes = std::fs::read(&path)
                            .map_err(|err| format!("{}: {err}", path.display()))?;
                        if sha256_hex(&bytes) == sha256 {
                            return Ok(Some(bytes));
                        }
                    }
                }
                if let Some(ui) = module.ui.as_ref() {
                    let assets_rel = archive::safe_relative(&ui.normalized_assets())?;
                    let assets_dir = code_dir.join(&assets_rel);
                    if seen.insert(assets_dir.clone()) {
                        let blob = pack_ui_blob(&code_dir, &assets_dir)?;
                        if sha256_hex(&blob) == sha256 {
                            return Ok(Some(blob));
                        }
                    }
                }
                if let Some(tui) = module.tui.as_ref() {
                    let tui_rel = archive::safe_relative(&tui.normalized_wasm())?;
                    let tui_path = code_dir.join(&tui_rel);
                    if seen.insert(tui_path.clone()) {
                        let bytes = read_confined_file(&code_dir, &tui_path)?;
                        if sha256_hex(&bytes) == sha256 {
                            return Ok(Some(bytes));
                        }
                    }
                }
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

fn read_confined_file(code_dir: &Path, target: &Path) -> Result<Vec<u8>, String> {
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

fn pack_ui_blob(code_dir: &Path, assets_dir: &Path) -> Result<Vec<u8>, String> {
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
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(
            zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0).expect("valid zip epoch"),
        );
    for (rel, bytes) in files {
        writer
            .start_file(rel, opts)
            .map_err(|err| format!("zip write error: {err}"))?;
        writer
            .write_all(&bytes)
            .map_err(|err| format!("zip write error: {err}"))?;
    }
    Ok(writer
        .finish()
        .map_err(|err| format!("zip finish error: {err}"))?
        .into_inner())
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
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string()).expect("bundle.json");
        let mut state = BundleState::new("demo-tui", "0.1.0");
        state.enabled = true;
        state.save(&dirs.state()).expect("state");

        let runtime = WasmRuntime::new().expect("runtime");
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths,
            ModuleTarget::Kernel,
        )));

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
}
