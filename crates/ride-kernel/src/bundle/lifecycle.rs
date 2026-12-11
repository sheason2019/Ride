//! Bundle lifecycle management: enable/disable, removal, boot mounting, and listings.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::archive;
use super::cas::{BlobCas, OciAssetIndex};
use super::install::{BundleReport, CommitOptions, ModuleLoader, names};
use super::layout::stage_from_cas;
use super::oci_contract::{
    parse_and_validate_manifest, parse_sha256_digest, validate_config_and_layers,
};
use super::state::{BundleSource, BundleState};
use super::{BundleDirs, BundleView, pending_permissions, valid_bundle_name};
use crate::wasm::{BundleManifest, DangerousPermission, Placement};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

impl ModuleLoader {
    /// Turn an installed bundle on or off. Enabling refuses while any declared
    /// permission is unapproved, rather than running it without the host
    /// capabilities it asked for.
    pub async fn set_enabled(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        enabled: bool,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        let mut state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("bundle `{name}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs)?;
        if !enabled {
            let report = self.report(&manifest, false, Vec::new(), Vec::new());
            for module in manifest
                .modules
                .iter()
                .filter(|module| module.target == self.context.target && module.wasm.is_some())
            {
                bus.unmount(&module.name).await?;
            }
            state.enabled = false;
            state.save(&dirs.state())?;
            self.bump_generation();
            return Ok(report);
        }
        let mut approved_now = false;
        for permission in approve {
            if manifest.permissions.dangerous.contains(permission)
                && !state.approved.contains(permission)
            {
                state.approved.push(*permission);
                approved_now = true;
            }
        }
        if approved_now {
            state.save(&dirs.state())?;
        }
        let pending = pending_permissions(&manifest.permissions, &state.approved);
        if !pending.is_empty() {
            return Err(format!(
                "bundle `{name}` declares dangerous permissions nobody approved: {}",
                names(&pending).join(", ")
            ));
        }
        let modules = self.prepare_bundle(&dirs, &manifest, &state.approved)?;
        let modules = self.probe_batch(bus, modules).await?;
        let mut warnings = Vec::new();
        let (orders, repositioned) = self
            .mount_probed_from(bus, modules, &state.module_orders)
            .await?;
        warnings.extend(repositioned);
        state.enabled = true;
        state.module_orders = orders;
        state.last_error = None;
        state.save(&dirs.state())?;
        self.bump_generation();
        Ok(self.report(&manifest, true, Vec::new(), warnings))
    }

    /// Unmount a bundle and delete its code and record. Its `data/` survives
    /// unless `purge`.
    pub async fn remove(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        purge: bool,
    ) -> Result<(), String> {
        let _serialized = self.lock.lock().await;
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        if !dirs.state().is_file() && !dirs.code().is_dir() {
            return Err(format!("bundle `{name}` is not installed"));
        }
        let module_names = match self.installed_manifest(&dirs) {
            Ok(manifest) => manifest
                .modules
                .iter()
                .filter(|module| module.target == self.context.target)
                .map(|module| module.name.clone())
                .collect(),
            Err(_) => vec![name.to_string()],
        };
        let mounted = bus.mounted_modules();
        for module in &module_names {
            if mounted
                .iter()
                .any(|mounted_module| mounted_module == module)
            {
                bus.unmount(module).await?;
            }
        }
        let _ = std::fs::remove_file(dirs.state());
        let _ = std::fs::remove_dir_all(dirs.code());
        if purge {
            let _ = std::fs::remove_dir_all(dirs.data());
            let encoded_root = self
                .context
                .paths
                .root()
                .join("bundles")
                .join(crate::RidePaths::encode_sandbox_segment(name));
            let _ = std::fs::remove_dir_all(encoded_root.join("modules"));
            let _ = std::fs::remove_dir_all(self.context.paths.bundle_sandbox(name));
            if encoded_root != dirs.root
                && encoded_root
                    .read_dir()
                    .map(|mut d| d.next().is_none())
                    .unwrap_or(false)
            {
                let _ = std::fs::remove_dir(&encoded_root);
            }
        }
        self.bump_generation();
        Ok(())
    }

    /// Mount every installed bundle that is switched on and fully approved onto `orchestrator`.
    pub fn mount_installed(
        &self,
        orchestrator: &crate::wasm::Orchestrator,
        skip: &[String],
    ) -> Result<(), String> {
        let bus = orchestrator.bus();
        let mut pending: Vec<(usize, String, usize, Arc<dyn crate::wasm::BusModule>)> = Vec::new();
        let mut broken = Vec::new();
        for state in self.list()? {
            if skip.contains(&state.name) {
                continue;
            }
            match self.mountable_modules(&state) {
                Ok(modules) => {
                    for (index, module) in modules.into_iter().enumerate() {
                        let name = module.manifest().name;
                        let saved = state.module_orders.get(&name).copied();
                        pending.push((
                            saved.unwrap_or(usize::MAX),
                            state.name.clone(),
                            index,
                            module,
                        ));
                    }
                }
                Err(err) => {
                    eprintln!("bundle `{}` did not mount: {err}", state.name);
                    let mut stopped = state.clone();
                    stopped.last_error = Some(err.clone());
                    let dirs = BundleDirs::new(&self.context.paths, &state.name);
                    let _ = stopped.save(&dirs.state());
                    broken.push(format!("{}: {err}", state.name));
                }
            }
        }
        pending.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for (saved, _bundle, _index, module) in pending {
            let name = module.manifest().name;
            let placement = if saved == usize::MAX {
                Placement::Fresh
            } else {
                Placement::At(saved)
            };
            let result = bus
                .mount_local(placement, Arc::clone(&module))
                .or_else(|err| {
                    if err.contains("is held by module") {
                        bus.mount_local(Placement::Fresh, Arc::clone(&module))
                    } else {
                        Err(err)
                    }
                });
            if let Err(err) = result {
                broken.push(format!("{name}: {err}"));
            }
        }
        if broken.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "{} of the installed bundle modules did not mount: {}",
                broken.len(),
                broken.join("; ")
            ))
        }
    }

    fn prepare_bundle(
        &self,
        dirs: &BundleDirs,
        manifest: &BundleManifest,
        approved: &[DangerousPermission],
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        self.prepare_bundle_from(&dirs.code(), manifest, approved)
    }

    pub(super) fn prepare_bundle_from(
        &self,
        code: &std::path::Path,
        manifest: &BundleManifest,
        approved: &[DangerousPermission],
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        let mut prepared = Vec::new();
        for module in manifest
            .modules
            .iter()
            .filter(|module| module.target == self.context.target)
        {
            let Some(wasm) = module.wasm.as_deref() else {
                continue;
            };
            let perms = manifest.module_permissions(module, approved);
            let context =
                self.context
                    .bundle_context(&manifest.name, &module.name, &perms.dangerous);
            let path = code.join(wasm);
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            prepared.push(Arc::new(self.context.runtime.prepare_module(
                module.clone(),
                context,
                &bytes,
            )?) as Arc<dyn crate::wasm::BusModule>);
        }
        Ok(prepared)
    }

    fn mountable_modules(
        &self,
        state: &BundleState,
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        if !dirs.code().join(archive::MANIFEST).is_file() || !state.enabled {
            return Ok(Vec::new());
        }
        let manifest = self.installed_manifest(&dirs)?;
        if !pending_permissions(&manifest.permissions, &state.approved).is_empty() {
            return Ok(Vec::new());
        }
        self.prepare_bundle(&dirs, &manifest, &state.approved)
    }

    /// Every installed bundle, as the daemon would answer "is this running?".
    pub fn list(&self) -> Result<Vec<BundleState>, String> {
        let root = BundleDirs::bundles_root(&self.context.paths);
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Ok(Vec::new());
        };
        let mut states = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let dirs = BundleDirs::new(&self.context.paths, &name);
            if let Some(mut state) = BundleState::load(&dirs.state())? {
                if state.enabled {
                    let pending = self
                        .installed_manifest(&dirs)
                        .map(|manifest| pending_permissions(&manifest.permissions, &state.approved))
                        .unwrap_or_default();
                    if !pending.is_empty() {
                        state.enabled = false;
                    }
                }
                states.push(state);
            }
        }
        states.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(states)
    }

    pub(super) fn installed_manifest(&self, dirs: &BundleDirs) -> Result<BundleManifest, String> {
        let path = dirs.code().join(archive::MANIFEST);
        let raw =
            std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        BundleManifest::parse(&raw)
    }

    /// Every installed bundle as a client reads it: the record joined with the
    /// manifest in `code/`.
    pub fn list_views(&self) -> Result<Vec<BundleView>, String> {
        let mut views: Vec<BundleView> = self
            .list()?
            .into_iter()
            .map(|state| self.view_of(state))
            .collect();
        views.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(views)
    }

    fn view_of(&self, state: BundleState) -> BundleView {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        match self.installed_manifest(&dirs) {
            Ok(manifest) => {
                let pending = pending_permissions(&manifest.permissions, &state.approved);
                BundleView {
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    enabled: state.enabled && pending.is_empty(),
                    declared: manifest.permissions.dangerous.clone(),
                    approved: state.approved.clone(),
                    pending,
                    modules: manifest
                        .modules
                        .iter()
                        .map(|module| module.name.clone())
                        .collect(),
                    essential: manifest.essential,
                    order: state.module_orders.values().copied().min().unwrap_or(0),
                    source: state.source.clone(),
                    installed_at: state.installed_at.clone(),
                    last_error: state.last_error.clone(),
                }
            }
            Err(err) => BundleView {
                name: state.name.clone(),
                version: state.version.clone(),
                enabled: false,
                declared: Vec::new(),
                approved: state.approved.clone(),
                pending: Vec::new(),
                modules: Vec::new(),
                essential: false,
                order: state.module_orders.values().copied().min().unwrap_or(0),
                source: state.source.clone(),
                installed_at: state.installed_at.clone(),
                last_error: Some(state.last_error.unwrap_or(err)),
            },
        }
    }

    /// Roll back an OCI-installed bundle offline using its recorded `last_good_digest`
    /// and local host CAS blobs (zero network calls).
    pub async fn rollback(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        let state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("bundle `{name}` is not installed"))?;
        let (reference, prev_digest) = match &state.source {
            BundleSource::Oci {
                reference,
                last_good_digest: Some(prev),
                ..
            } => (reference.clone(), prev.clone()),
            BundleSource::Oci { .. } => {
                return Err(format!(
                    "bundle `{name}` has no previous OCI revision to roll back to"
                ));
            }
            _ => {
                return Err(format!(
                    "bundle `{name}` was not installed from an OCI source"
                ));
            }
        };

        let cas = BlobCas::new(self.context.paths.blob_cache());
        let prev_hex = parse_sha256_digest(&prev_digest)?;
        let manifest_bytes = cas
            .read_verified(&prev_hex)?
            .ok_or_else(|| format!("previous OCI manifest `{prev_digest}` is missing from CAS"))?;
        let validated = parse_and_validate_manifest(&manifest_bytes, Some(&prev_hex))?;
        let config_bytes = cas
            .read_verified(&validated.config_digest)?
            .ok_or_else(|| {
                format!(
                    "previous OCI config `sha256:{}` is missing from CAS",
                    validated.config_digest
                )
            })?;
        let bundle_manifest = validate_config_and_layers(&validated, &config_bytes)?;
        for layer in &validated.layers {
            if !cas.has_verified(&layer.digest_hex, Some(layer.size)) {
                return Err(format!(
                    "cannot roll back `{name}` offline: CAS blob `{}` is missing",
                    layer.title
                ));
            }
        }
        let staging = stage_from_cas(
            &self.context.paths,
            self.context.target,
            &cas,
            &validated,
            &bundle_manifest,
        )?;
        let source = BundleSource::Oci {
            reference,
            digest: prev_digest,
            config_digest: format!("sha256:{}", validated.config_digest),
            last_good_digest: None,
        };
        self.commit_staged_bundle(
            bus,
            &bundle_manifest,
            &staging,
            &[],
            CommitOptions {
                source,
                expected_name: Some(name),
                preserve_last_good: false,
                inherit_approvals: true,
            },
        )
        .await
    }

    /// Garbage-collect unreferenced blobs in `<home>/blobs/sha256/`.
    pub async fn gc_blobs(&self) -> Result<GcReport, String> {
        let _serialized = self.lock.lock().await;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let mut kept = HashSet::new();
        for state in self.list()? {
            let dirs = BundleDirs::new(&self.context.paths, &state.name);
            if let Some(assets) = OciAssetIndex::load(&dirs.code()) {
                for blob in assets.wasm_blobs.values().chain(assets.ui_layers.values()) {
                    kept.insert(blob.sha256.clone());
                }
            }
            if let BundleSource::Oci {
                digest,
                config_digest,
                last_good_digest,
                ..
            } = &state.source
            {
                mark_oci_tree(&cas, digest, &mut kept);
                if let Ok(cfg_hex) = parse_sha256_digest(config_digest) {
                    kept.insert(cfg_hex);
                }
                if let Some(prev) = last_good_digest {
                    mark_oci_tree(&cas, prev, &mut kept);
                }
            }
        }

        let mut report = GcReport::default();
        for (hex, size) in cas.list_digests()? {
            if kept.contains(&hex) {
                report.kept_blobs += 1;
            } else if cas.remove(&hex)? {
                report.removed_blobs += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(size);
            }
        }
        Ok(report)
    }
}

fn mark_oci_tree(cas: &BlobCas, manifest_digest: &str, kept: &mut HashSet<String>) {
    let Ok(hex) = parse_sha256_digest(manifest_digest) else {
        return;
    };
    kept.insert(hex.clone());
    let Ok(Some(bytes)) = cas.read_verified(&hex) else {
        return;
    };
    let Ok(validated) = parse_and_validate_manifest(&bytes, Some(&hex)) else {
        return;
    };
    kept.insert(validated.config_digest);
    for layer in validated.layers {
        kept.insert(layer.digest_hex);
    }
}
