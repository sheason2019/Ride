//! Client-target bundle manifest generation, content-addressed blob lookup,
//! and guest preparation for thin clients pulling modules from the daemon.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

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
        for (manifest, code_dir, bundle_approved) in self.collect_client_sources()? {
            for module in manifest
                .modules
                .iter()
                .filter(|m| m.target == ModuleTarget::Client)
            {
                let Some(wasm) = module.wasm.as_deref() else {
                    continue;
                };
                let path = code_dir.join(wasm);
                let bytes =
                    std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
                let approved = manifest
                    .module_permissions(module, &bundle_approved)
                    .dangerous;
                modules.push(ClientBundleModuleEntry {
                    bundle: manifest.name.clone(),
                    version: manifest.version.clone(),
                    manifest: module.clone(),
                    approved,
                    sha256: sha256_hex(&bytes),
                    size: bytes.len() as u64,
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
                .filter(|m| m.target == ModuleTarget::Client)
            {
                let Some(wasm) = module.wasm.as_deref() else {
                    continue;
                };
                let path = code_dir.join(wasm);
                if !seen.insert(path.clone()) {
                    continue;
                }
                let bytes =
                    std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
                if sha256_hex(&bytes) == sha256 {
                    return Ok(Some(bytes));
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
        let context = self.context().bundle_context(
            bundle_name,
            self.context().paths.bundle_sandbox(bundle_name),
            approved,
        );
        Ok(Arc::new(self.context().runtime.prepare_module(
            manifest.clone(),
            context,
            bytes,
        )?))
    }
}
