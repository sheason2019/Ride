//! Bundle lifecycle management: enable/disable, removal, boot mounting, and listings.

use std::collections::{BTreeMap, HashSet};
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
use super::{
    BundleDirs, BundleModuleView, BundleView, bundle_effectively_enabled, pending_permissions,
    valid_bundle_name,
};
use crate::wasm::{BundleManifest, DangerousPermission, ModuleManifest, Placement};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

impl ModuleLoader {
    /// Turn an installed bundle on or off. Enabling refuses while any declared
    /// permission is unapproved, rather than running it without the host
    /// capabilities it asked for. Once permissions are satisfied, `enabled`
    /// captures the user's declarative switch while any runtime startup error
    /// is recorded in `last_error`.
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
        let manifest = self.installed_manifest(&dirs);
        if !enabled {
            let names: Vec<String> = match &manifest {
                Ok(manifest) => manifest
                    .modules
                    .iter()
                    .filter(|module| module.target == self.context.target && module.wasm.is_some())
                    .map(|module| module.name.clone())
                    .collect(),
                Err(_) => vec![name.to_string()],
            };
            unmount_named_modules(bus, &names).await?;
            self.clear_bundle_fingerprints(name);
            state.enabled = false;
            state.last_error = None;
            state.save(&dirs.state())?;
            self.bump_generation();
            let report = match &manifest {
                Ok(manifest) => self.report(manifest, false, Vec::new(), Vec::new()),
                Err(_) => BundleReport {
                    name: state.name,
                    version: state.version,
                    installed: true,
                    enabled: false,
                    pending: Vec::new(),
                    warnings: Vec::new(),
                    last_error: None,
                },
            };
            return Ok(report);
        }
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(err) => {
                state.enabled = true;
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                return Ok(BundleReport {
                    name: state.name,
                    version: state.version,
                    installed: true,
                    enabled: true,
                    pending: Vec::new(),
                    warnings: Vec::new(),
                    last_error: Some(err),
                });
            }
        };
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
        let activation = match self.prepare_bundle_with_fps(
            &dirs.code(),
            &manifest,
            &state.approved,
            &state.disabled_modules,
        ) {
            Ok(with_fps) => {
                let modules: Vec<_> = with_fps.iter().map(|(m, _)| Arc::clone(m)).collect();
                match self.probe_batch(bus, modules).await {
                    Ok(probed) => self
                        .mount_probed_from(bus, probed, &state.module_orders)
                        .await
                        .map(|res| (res, with_fps)),
                    Err(err) => Err(err),
                }
            }
            Err(err) => Err(err),
        };
        match activation {
            Ok(((orders, warnings), with_fps)) => {
                let fps: Vec<(String, String)> = with_fps
                    .into_iter()
                    .map(|(m, fp)| (m.manifest().name, fp))
                    .collect();
                self.record_mounted_fingerprints(name, &fps);
                state.enabled = true;
                // A module the user switched off keeps its onion position, so
                // re-enabling it later puts it back where it was.
                let mut merged =
                    retained_disabled_orders(&state.module_orders, &state.disabled_modules);
                merged.extend(orders);
                state.module_orders = merged;
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(&manifest, true, Vec::new(), warnings))
            }
            Err(err) => {
                let kernel_modules: Vec<String> = manifest
                    .modules
                    .iter()
                    .filter(|module| module.target == self.context.target && module.wasm.is_some())
                    .map(|module| module.name.clone())
                    .collect();
                let _ = unmount_named_modules(bus, &kernel_modules).await;
                self.clear_bundle_fingerprints(name);
                state.enabled = true;
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                let mut report = self.report(&manifest, true, Vec::new(), Vec::new());
                report.last_error = Some(err);
                Ok(report)
            }
        }
    }

    /// Switch one module of an installed bundle on or off, leaving the rest
    /// of the bundle — and the bundle-level switch itself — untouched.
    ///
    /// Every module of every bundle may be toggled: there is no exemption
    /// for essential bundles or core-phase modules, because the kernel's
    /// own job is daemon and bundle management, and a module the user
    /// switched off is off on purpose, recoverable any time from the same
    /// switch. What this door refuses is activation under a closed
    /// bundle-level gate: enabling one module while the bundle is switched
    /// off, or while dangerous permissions are still pending approval, is
    /// an error. Approvals are granted to a whole bundle in a shell, never
    /// smuggled in through a module, and this operation carries no approve
    /// parameter at all. Turning a module *off* is always recorded, even
    /// while the bundle gate is closed, so the choice survives the later
    /// approval or enable.
    pub async fn set_module_enabled(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        module_name: &str,
        enabled: bool,
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        let mut state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("bundle `{name}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs)?;
        let module = manifest
            .modules
            .iter()
            .find(|module| module.name == module_name)
            .ok_or_else(|| format!("bundle `{name}` has no module `{module_name}`"))?
            .clone();
        let pending = pending_permissions(&manifest.permissions, &state.approved);
        let bundle_on = bundle_effectively_enabled(&manifest, &state);
        if enabled {
            if !state.enabled {
                return Err(format!(
                    "bundle `{name}` is disabled: enable the bundle before enabling module `{module_name}`"
                ));
            }
            if !pending.is_empty() {
                return Err(format!(
                    "bundle `{name}` declares dangerous permissions nobody approved: {}",
                    names(&pending).join(", ")
                ));
            }
            if !state
                .disabled_modules
                .iter()
                .any(|disabled| disabled == module_name)
            {
                return Ok(self.report(&manifest, bundle_on, pending, Vec::new()));
            }
            let mut warnings = Vec::new();
            if module.target == self.context.target && module.wasm.is_some() {
                // Probe before anything is recorded: a module that cannot
                // start leaves the user's toggle exactly as it was.
                let Some(prepared) =
                    self.prepare_one_module(&dirs.code(), &manifest, &module, &state.approved)?
                else {
                    return Err(format!(
                        "module `{module_name}` of bundle `{name}` has no wasm to mount"
                    ));
                };
                let probed = self.probe_batch(bus, vec![prepared]).await?;
                let (orders, repositioned) = self
                    .mount_probed_from(bus, probed, &state.module_orders)
                    .await?;
                warnings.extend(repositioned);
                if let Some(at) = orders.get(module_name).copied() {
                    state.module_orders.insert(module_name.to_string(), at);
                }
                if let Ok(fp) =
                    Self::module_fingerprint(&dirs.code(), &manifest, &module, &state.approved)
                {
                    self.record_mounted_fingerprints(name, &[(module_name.to_string(), fp)]);
                }
            }
            state
                .disabled_modules
                .retain(|disabled| disabled != module_name);
            state.save(&dirs.state())?;
            self.bump_generation();
            return Ok(self.report(&manifest, bundle_on, pending, warnings));
        }
        if state
            .disabled_modules
            .iter()
            .any(|disabled| disabled == module_name)
        {
            return Ok(self.report(&manifest, bundle_on, pending, Vec::new()));
        }
        if module.target == self.context.target && module.wasm.is_some() {
            unmount_named_modules(bus, &[module_name.to_string()]).await?;
            self.clear_module_fingerprint(name, module_name);
        }
        state.disabled_modules.push(module_name.to_string());
        state.disabled_modules.sort();
        state.disabled_modules.dedup();
        state.save(&dirs.state())?;
        self.bump_generation();
        Ok(self.report(&manifest, bundle_on, pending, Vec::new()))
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
        unmount_named_modules(bus, &module_names).await?;
        self.clear_bundle_fingerprints(name);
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

    /// Persist (or clear) `last_error` on an installed bundle's `state.json`
    /// when it changed, leaving untouched records off disk.
    pub(crate) fn record_bundle_error(&self, name: &str, error: Option<String>) {
        let dirs = BundleDirs::new(&self.context.paths, name);
        if let Ok(Some(mut state)) = BundleState::load(&dirs.state())
            && state.last_error != error
        {
            state.last_error = error;
            let _ = state.save(&dirs.state());
        }
    }

    /// Mount every installed bundle that is switched on and fully approved onto `orchestrator`.
    pub fn mount_installed(&self, orchestrator: &crate::wasm::Orchestrator) -> Result<(), String> {
        let bus = orchestrator.bus();
        let mut pending: Vec<(
            usize,
            String,
            usize,
            Arc<dyn crate::wasm::BusModule>,
            String,
        )> = Vec::new();
        let mut broken = Vec::new();
        for state in self.list()? {
            match self.mountable_modules_with_fps(&state) {
                Ok(modules) => {
                    for (index, (module, fp)) in modules.into_iter().enumerate() {
                        let name = module.manifest().name;
                        let saved = state.module_orders.get(&name).copied();
                        pending.push((
                            saved.unwrap_or(usize::MAX),
                            state.name.clone(),
                            index,
                            module,
                            fp,
                        ));
                    }
                }
                Err(err) => {
                    eprintln!("bundle `{}` did not mount: {err}", state.name);
                    self.record_bundle_error(&state.name, Some(err.clone()));
                    broken.push(format!("{}: {err}", state.name));
                }
            }
        }
        pending.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut failed_mount_bundles = HashSet::new();
        let mut mounted_fps: Vec<(String, String, String)> = Vec::new();
        for (saved, bundle, _index, module, fp) in pending {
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
                self.record_bundle_error(&bundle, Some(err.clone()));
                failed_mount_bundles.insert(bundle);
                broken.push(format!("{name}: {err}"));
            } else {
                mounted_fps.push((bundle, name, fp));
            }
        }
        for (bundle, name, fp) in mounted_fps {
            if !failed_mount_bundles.contains(&bundle) {
                self.record_mounted_fingerprints(&bundle, &[(name, fp)]);
            }
        }
        for bundle in failed_mount_bundles {
            bus.remove_bundle_local(&bundle);
            self.clear_bundle_fingerprints(&bundle);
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

    fn prepare_bundle_with_fps(
        &self,
        code: &std::path::Path,
        manifest: &BundleManifest,
        approved: &[DangerousPermission],
        disabled_modules: &[String],
    ) -> Result<Vec<(Arc<dyn crate::wasm::BusModule>, String)>, String> {
        let mut out = Vec::new();
        for module in manifest
            .modules
            .iter()
            .filter(|m| m.target == self.context.target && !disabled_modules.contains(&m.name))
        {
            if let Some(prepared) = self.prepare_one_module(code, manifest, module, approved)? {
                let fp = Self::module_fingerprint(code, manifest, module, approved)?;
                out.push((prepared, fp));
            }
        }
        Ok(out)
    }

    fn mountable_modules_with_fps(
        &self,
        state: &BundleState,
    ) -> Result<Vec<(Arc<dyn crate::wasm::BusModule>, String)>, String> {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        if !dirs.code().join(archive::MANIFEST).is_file() || !state.enabled {
            return Ok(Vec::new());
        }
        let manifest = self.installed_manifest(&dirs)?;
        if !bundle_effectively_enabled(&manifest, state) {
            return Ok(Vec::new());
        }
        self.prepare_bundle_with_fps(
            &dirs.code(),
            &manifest,
            &state.approved,
            &state.disabled_modules,
        )
    }

    /// Compile one declared module from `code`. `Ok(None)` for a module that
    /// carries no wasm (a pure UI/TUI entry, which never mounts here).
    pub(super) fn prepare_one_module(
        &self,
        code: &std::path::Path,
        manifest: &BundleManifest,
        module: &ModuleManifest,
        approved: &[DangerousPermission],
    ) -> Result<Option<Arc<dyn crate::wasm::BusModule>>, String> {
        let Some(wasm) = module.wasm.as_deref() else {
            return Ok(None);
        };
        let perms = manifest.module_permissions(module, approved);
        let context = self
            .context
            .bundle_context(&manifest.name, &module.name, &perms.dangerous);
        let path = code.join(wasm);
        let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(Some(Arc::new(
            self.context
                .runtime
                .prepare_module(module.clone(), context, &bytes)?,
        ) as Arc<dyn crate::wasm::BusModule>))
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
                let disabled_modules: Vec<String> = state
                    .disabled_modules
                    .iter()
                    .filter(|name| manifest.modules.iter().any(|module| &module.name == *name))
                    .cloned()
                    .collect();
                let module_views: Vec<BundleModuleView> = manifest
                    .modules
                    .iter()
                    .map(|module| BundleModuleView {
                        name: module.name.clone(),
                        target: module.target,
                        enabled: !disabled_modules.contains(&module.name),
                        has_wasm: module.wasm.is_some(),
                        has_ui: module.ui.is_some(),
                        has_tui: module.tui.is_some(),
                    })
                    .collect();
                BundleView {
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    enabled: bundle_effectively_enabled(&manifest, &state),
                    declared: manifest.permissions.dangerous.clone(),
                    approved: state.approved.clone(),
                    pending,
                    modules: manifest
                        .modules
                        .iter()
                        .map(|module| module.name.clone())
                        .collect(),
                    disabled_modules,
                    module_views,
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
                enabled: state.enabled,
                declared: Vec::new(),
                approved: state.approved.clone(),
                pending: Vec::new(),
                modules: Vec::new(),
                disabled_modules: state.disabled_modules.clone(),
                module_views: Vec::new(),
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

/// Unmount every named module that is currently on the table. Naming a
/// module that is not mounted is a no-op, so callers can pass a manifest's
/// whole module list without re-checking the table themselves.
pub(super) async fn unmount_named_modules(
    bus: &crate::wasm::Bus,
    names: &[String],
) -> Result<(), String> {
    let mounted = bus.mounted_modules();
    for name in names {
        if mounted.iter().any(|mounted| mounted == name) {
            bus.unmount(name).await?;
        }
    }
    Ok(())
}

/// The saved onion positions of the modules the user switched off, kept
/// across a whole-bundle enable or upgrade so each one returns to its own
/// place when it is switched back on.
fn retained_disabled_orders(
    orders: &BTreeMap<String, usize>,
    disabled_modules: &[String],
) -> BTreeMap<String, usize> {
    orders
        .iter()
        .filter(|(name, _)| disabled_modules.contains(name))
        .map(|(name, at)| (name.clone(), *at))
        .collect()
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::bundle::LoaderContext;
    use crate::host::RidePaths;
    use crate::wasm::{Bus, ModuleTarget, Orchestrator, WasmRuntime};

    /// A UI-only module entry: toggling it exercises the state record and
    /// the listing without needing a compilable wasm file.
    fn ui_module(name: &str, phase: &str) -> serde_json::Value {
        serde_json::json!({
            "name": name,
            "version": "0.1.0",
            "target": "kernel",
            "phase": phase,
            "ui": {
                "mode": "esm",
                "entry": "ui/entry.js",
                "assets": "ui",
                "routes": [{ "path": "/x", "title": "X", "placement": "sidebar" }],
            },
        })
    }

    fn seed_bundle(
        home: &std::path::Path,
        name: &str,
        manifest: serde_json::Value,
        tune: impl Fn(&mut BundleState),
    ) -> BundleDirs {
        let paths = RidePaths::new(home);
        let dirs = BundleDirs::new(&paths, name);
        std::fs::create_dir_all(dirs.code().join("ui")).expect("code dir");
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string()).expect("manifest");
        std::fs::write(dirs.code().join("ui/entry.js"), "export {};").expect("entry");
        let mut state = BundleState::new(name, "0.1.0");
        state.enabled = true;
        tune(&mut state);
        state.save(&dirs.state()).expect("state");
        dirs
    }

    fn harness() -> (tempfile::TempDir, Arc<ModuleLoader>, Orchestrator, Bus) {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let runtime = WasmRuntime::new().expect("runtime");
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths,
            ModuleTarget::Kernel,
        )));
        let orchestrator = Orchestrator::new().with_loader(Arc::clone(&loader));
        let bus = orchestrator.bus();
        (home, loader, orchestrator, bus)
    }

    fn two_module_manifest(essential: bool, phase: &str) -> serde_json::Value {
        serde_json::json!({
            "name": "toggle-demo",
            "version": "0.1.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "essential": essential,
            "modules": [ui_module("ui-a", phase), ui_module("ui-b", "extension")],
        })
    }

    #[tokio::test]
    async fn disabling_one_module_records_it_and_keeps_its_order() {
        let (home, loader, _orchestrator, bus) = harness();
        let dirs = seed_bundle(
            home.path(),
            "toggle-demo",
            two_module_manifest(false, "extension"),
            |state| {
                state.module_orders.insert("ui-a".to_string(), 5);
                state.module_orders.insert("ui-b".to_string(), 6);
            },
        );

        let report = loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", false)
            .await
            .expect("disable one module");
        assert!(report.enabled, "the bundle itself stays on: {report:?}");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(saved.disabled_modules, vec!["ui-a".to_string()]);
        assert_eq!(saved.module_orders.get("ui-a"), Some(&5));
        assert!(saved.enabled, "the bundle switch is not the module switch");

        let view = loader
            .list_views()
            .expect("views")
            .into_iter()
            .find(|view| view.name == "toggle-demo")
            .expect("view");
        assert_eq!(view.disabled_modules, vec!["ui-a".to_string()]);
        let view_a = view
            .module_views
            .iter()
            .find(|module| module.name == "ui-a")
            .expect("ui-a view");
        assert!(!view_a.enabled && view_a.has_ui && !view_a.has_wasm);
        let view_b = view
            .module_views
            .iter()
            .find(|module| module.name == "ui-b")
            .expect("ui-b view");
        assert!(view_b.enabled, "the sibling module is untouched");

        // Disabling again is idempotent, not an error and not a duplicate.
        loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", false)
            .await
            .expect("disable again");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(saved.disabled_modules, vec!["ui-a".to_string()]);
    }

    #[tokio::test]
    async fn an_essential_bundles_core_module_can_be_disabled() {
        // The kernel exists to manage the daemon and its bundles; modules
        // are capabilities on top of it. A user switching off one module —
        // even a core-phase module of the essential bundle — is honoured,
        // and switches it back on from the same place.
        let (home, loader, _orchestrator, bus) = harness();
        let dirs = seed_bundle(
            home.path(),
            "toggle-demo",
            two_module_manifest(true, "core"),
            |_| {},
        );

        loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", false)
            .await
            .expect("essential core modules are not locked");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(saved.disabled_modules, vec!["ui-a".to_string()]);

        loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", true)
            .await
            .expect("and back on");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert!(saved.disabled_modules.is_empty());
    }

    #[tokio::test]
    async fn enabling_a_module_under_a_closed_bundle_gate_is_refused() {
        let (home, loader, _orchestrator, bus) = harness();
        seed_bundle(
            home.path(),
            "toggle-demo",
            two_module_manifest(false, "extension"),
            |state| {
                state.enabled = false;
                state.disabled_modules = vec!["ui-a".to_string()];
            },
        );
        let err = loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", true)
            .await
            .expect_err("a disabled bundle activates nothing");
        assert!(err.contains("enable the bundle"), "{err}");

        // Switching a module off under a closed gate still records the
        // choice, so it holds when the bundle is enabled later.
        loader
            .set_module_enabled(&bus, "toggle-demo", "ui-b", false)
            .await
            .expect("disabling records under a closed gate");
        let view = loader
            .list_views()
            .expect("views")
            .into_iter()
            .find(|view| view.name == "toggle-demo")
            .expect("view");
        assert_eq!(
            view.disabled_modules,
            vec!["ui-a".to_string(), "ui-b".to_string()]
        );
    }

    #[tokio::test]
    async fn enabling_a_module_with_pending_permissions_is_refused() {
        let (home, loader, _orchestrator, bus) = harness();
        let mut manifest = two_module_manifest(false, "extension");
        manifest["permissions"] = serde_json::json!({ "dangerous": ["host_fs"] });
        let dirs = seed_bundle(home.path(), "toggle-demo", manifest, |state| {
            state.disabled_modules = vec!["ui-a".to_string()];
        });

        let err = loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", true)
            .await
            .expect_err("pending approval blocks activation, module-level too");
        assert!(err.contains("nobody approved"), "{err}");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(
            saved.disabled_modules,
            vec!["ui-a".to_string()],
            "a refused enable changes nothing"
        );
    }

    #[tokio::test]
    async fn toggling_an_unknown_module_is_refused() {
        let (home, loader, _orchestrator, bus) = harness();
        seed_bundle(
            home.path(),
            "toggle-demo",
            two_module_manifest(false, "extension"),
            |_| {},
        );
        let err = loader
            .set_module_enabled(&bus, "toggle-demo", "nope", false)
            .await
            .expect_err("the manifest declares no such module");
        assert!(err.contains("has no module `nope`"), "{err}");
    }

    #[tokio::test]
    async fn enabling_a_broken_bundle_records_enabled_and_last_error() {
        let (home, loader, _orchestrator, bus) = harness();
        let manifest = serde_json::json!({
            "name": "broken-demo",
            "version": "0.1.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": "broken-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "wasm": "missing.wasm",
            }],
        });
        let dirs = seed_bundle(home.path(), "broken-demo", manifest, |state| {
            state.last_error = Some("previous boot error".into());
        });

        let disabled = loader
            .set_enabled(&bus, "broken-demo", false, &[])
            .await
            .expect("disabling a broken bundle succeeds");
        assert!(!disabled.enabled);
        assert_eq!(disabled.last_error, None);
        let saved_disabled = BundleState::load(&dirs.state()).unwrap().unwrap();
        assert!(!saved_disabled.enabled);
        assert_eq!(saved_disabled.last_error, None);

        let reenabled = loader
            .set_enabled(&bus, "broken-demo", true, &[])
            .await
            .expect("enabling updates declarative state even when startup fails");
        assert!(reenabled.enabled);
        assert!(
            reenabled
                .last_error
                .as_deref()
                .is_some_and(|msg| msg.contains("missing.wasm")),
            "{reenabled:?}"
        );
        let saved_enabled = BundleState::load(&dirs.state()).unwrap().unwrap();
        assert!(saved_enabled.enabled);
        assert!(saved_enabled.last_error.is_some());

        let view = loader
            .list_views()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "broken-demo")
            .unwrap();
        assert!(view.enabled);
        assert!(view.last_error.is_some());
        assert!(
            loader.client_manifest().unwrap().modules.is_empty(),
            "errored bundle is still withheld from client distribution"
        );

        let disabled_again = loader
            .set_enabled(&bus, "broken-demo", false, &[])
            .await
            .expect("disabling clears runtime error again");
        assert!(!disabled_again.enabled);
        assert_eq!(disabled_again.last_error, None);
        assert_eq!(
            BundleState::load(&dirs.state())
                .unwrap()
                .unwrap()
                .last_error,
            None
        );
    }
}
