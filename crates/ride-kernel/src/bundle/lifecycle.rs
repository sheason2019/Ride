//! Bundle lifecycle management: enable/disable, removal, boot mounting, and listings.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::archive;
use super::cas::{BlobCas, OciAssetIndex};
use super::install::{BundleReport, CommitOptions, ModuleLoader, names, validate_approval_targets};
use super::layout::stage_from_cas;
use super::oci_contract::{
    parse_and_validate_manifest, parse_sha256_digest, validate_config_and_layers,
};
use super::state::{BundleSource, BundleState};
use super::{
    BundleDirs, BundleModuleView, BundleView, ModuleApprovalMap, bundle_has_active_modules,
    bundle_pending_permissions, module_approved_permissions, module_effectively_enabled,
    module_pending_permissions, valid_bundle_name,
};
use crate::wasm::{BundleManifest, DangerousPermission, ModuleManifest, Placement};

type PreparedModule = (Arc<dyn crate::wasm::BusModule>, String);
type PendingMount = (
    usize,
    String,
    usize,
    Arc<dyn crate::wasm::BusModule>,
    String,
);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

impl ModuleLoader {
    /// Batch-switch every module of an installed bundle on or off.
    ///
    /// - Turning off (`enabled: false`): unmounts all kernel modules, disables
    ///   every declared module in `state.disabled_modules`, and clears `last_error`.
    /// - Turning on (`enabled: true`): merges any supplied per-module `approve`
    ///   grants, clears `disabled_modules`, and activates all modules whose
    ///   dangerous permissions are satisfied (zero-perm or already-approved modules
    ///   start immediately while still-pending modules wait in `pending`). Refuses
    ///   only when *no* module can run and at least one module is pending approval.
    pub async fn set_enabled(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        enabled: bool,
        approve: &ModuleApprovalMap,
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        let mut state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("bundle `{name}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs);
        if !enabled {
            return self.disable_bundle(bus, name, &dirs, state, manifest).await;
        }
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(err) => {
                state.disabled_modules.clear();
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                return Ok(BundleReport {
                    name: state.name,
                    version: state.version,
                    installed: true,
                    enabled: true,
                    pending: BTreeMap::new(),
                    warnings: Vec::new(),
                    last_error: Some(err),
                });
            }
        };
        validate_approval_targets(&manifest, approve)?;
        let mut state_changed = false;
        for (module_name, perms) in approve {
            if let Some(module) = manifest.modules.iter().find(|m| &m.name == module_name)
                && grant_module_approvals(&mut state, module, perms)
            {
                state_changed = true;
            }
        }
        let pending = bundle_pending_permissions(&manifest, &state);
        let would_have_active = manifest
            .modules
            .iter()
            .any(|module| module_pending_permissions(module, &state).is_empty());
        if !would_have_active && !pending.is_empty() {
            if state_changed {
                state.save(&dirs.state())?;
                self.bump_generation();
            }
            return Err(format_pending_modules_error(name, &pending));
        }
        if !state.disabled_modules.is_empty() {
            state.disabled_modules.clear();
            state_changed = true;
        }
        if state_changed {
            state.save(&dirs.state())?;
        }
        let active_kernel_modules: Vec<&ModuleManifest> = manifest
            .modules
            .iter()
            .filter(|module| {
                module.target == self.context.target
                    && module.wasm.is_some()
                    && module_effectively_enabled(module, &state)
            })
            .collect();
        let mut to_mount = Vec::new();
        let mut kept_fps = Vec::new();
        let activation = (|| -> Result<Vec<PreparedModule>, String> {
            for module in &active_kernel_modules {
                let approved = module_approved_permissions(module, &state);
                let fp = Self::module_fingerprint(&dirs.code(), module, &approved)?;
                if self.has_matching_fingerprint(name, &module.name, &fp)
                    && bus.mounted_order(&module.name).is_some()
                {
                    kept_fps.push((module.name.clone(), fp));
                    continue;
                }
                if let Some(prepared) =
                    self.prepare_one_module(&dirs.code(), &manifest, module, &approved)?
                {
                    to_mount.push((prepared, fp));
                }
            }
            Ok(to_mount)
        })();
        let activation = match activation {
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
        let bundle_active = bundle_has_active_modules(&manifest, &state);
        match activation {
            Ok(((orders, warnings), with_fps)) => {
                let fps: Vec<(String, String)> = with_fps
                    .into_iter()
                    .map(|(m, fp)| (m.manifest().name, fp))
                    .collect();
                self.record_mounted_fingerprints(name, &fps);
                let mut merged =
                    retained_disabled_orders(&state.module_orders, &state.disabled_modules);
                for (mod_name, _) in &kept_fps {
                    if let Some(at) = bus.mounted_order(mod_name) {
                        merged.insert(mod_name.clone(), at);
                    }
                }
                merged.extend(orders);
                state.module_orders = merged;
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(&manifest, bundle_active, pending, warnings))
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
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                let mut report = self.report(&manifest, bundle_active, pending, Vec::new());
                report.last_error = Some(err);
                Ok(report)
            }
        }
    }

    async fn disable_bundle(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        dirs: &BundleDirs,
        mut state: BundleState,
        manifest: Result<BundleManifest, String>,
    ) -> Result<BundleReport, String> {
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
        if let Ok(manifest) = &manifest {
            state.disabled_modules = manifest
                .modules
                .iter()
                .map(|module| module.name.clone())
                .collect();
            state.disabled_modules.sort();
            state.disabled_modules.dedup();
        }
        state.last_error = None;
        state.save(&dirs.state())?;
        self.bump_generation();
        Ok(match &manifest {
            Ok(manifest) => self.report(
                manifest,
                false,
                bundle_pending_permissions(manifest, &state),
                Vec::new(),
            ),
            Err(_) => BundleReport {
                name: state.name,
                version: state.version,
                installed: true,
                enabled: false,
                pending: BTreeMap::new(),
                warnings: Vec::new(),
                last_error: None,
            },
        })
    }

    /// Switch one module of an installed bundle on or off, optionally granting
    /// dangerous permissions specifically for this module when enabling it.
    ///
    /// Every module of every bundle is independent: enabling a zero-permission
    /// or newly-approved module succeeds even while sibling modules in the same
    /// bundle remain disabled or pending approval.
    pub async fn set_module_enabled(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        module_name: &str,
        enabled: bool,
        approve: &[DangerousPermission],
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
        if enabled {
            let approved_now = grant_module_approvals(&mut state, &module, approve);
            let mod_pending = module_pending_permissions(&module, &state);
            if !mod_pending.is_empty() {
                if approved_now {
                    state.save(&dirs.state())?;
                    self.bump_generation();
                }
                return Err(format!(
                    "module `{module_name}` of bundle `{name}` declares dangerous permissions nobody approved: {}",
                    names(&mod_pending).join(", ")
                ));
            }
            let was_disabled = state.disabled_modules.iter().any(|d| d == module_name);
            let mod_approved = module_approved_permissions(&module, &state);
            let mut warnings = Vec::new();
            if module.target == self.context.target && module.wasm.is_some() {
                let fp = Self::module_fingerprint(&dirs.code(), &module, &mod_approved)?;
                if !(self.has_matching_fingerprint(name, module_name, &fp)
                    && bus.mounted_order(module_name).is_some())
                {
                    let Some(prepared) =
                        self.prepare_one_module(&dirs.code(), &manifest, &module, &mod_approved)?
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
                    self.record_mounted_fingerprints(name, &[(module_name.to_string(), fp)]);
                }
            }
            if was_disabled || approved_now {
                state
                    .disabled_modules
                    .retain(|disabled| disabled != module_name);
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
            }
            let pending = bundle_pending_permissions(&manifest, &state);
            let bundle_on = bundle_has_active_modules(&manifest, &state);
            return Ok(self.report(&manifest, bundle_on, pending, warnings));
        }
        if state
            .disabled_modules
            .iter()
            .any(|disabled| disabled == module_name)
        {
            let pending = bundle_pending_permissions(&manifest, &state);
            let bundle_on = bundle_has_active_modules(&manifest, &state);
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
        let pending = bundle_pending_permissions(&manifest, &state);
        let bundle_on = bundle_has_active_modules(&manifest, &state);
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
        let mut pending: Vec<PendingMount> = Vec::new();
        let mut broken = Vec::new();
        for (bundle_name, entry) in self.scan_bundle_entries() {
            let state = match entry {
                Ok(state) => state,
                Err(err) => {
                    eprintln!("bundle `{bundle_name}` did not mount: {err}");
                    broken.push(format!("{bundle_name}: {err}"));
                    continue;
                }
            };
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
        state: &BundleState,
    ) -> Result<Vec<PreparedModule>, String> {
        let mut out = Vec::new();
        for module in manifest
            .modules
            .iter()
            .filter(|m| m.target == self.context.target && module_effectively_enabled(m, state))
        {
            let approved = module_approved_permissions(module, state);
            if let Some(prepared) = self.prepare_one_module(code, manifest, module, &approved)? {
                let fp = Self::module_fingerprint(code, module, &approved)?;
                out.push((prepared, fp));
            }
        }
        Ok(out)
    }

    fn mountable_modules_with_fps(
        &self,
        state: &BundleState,
    ) -> Result<Vec<PreparedModule>, String> {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        if !dirs.code().join(archive::MANIFEST).is_file() {
            return Ok(Vec::new());
        }
        let manifest = self.installed_manifest(&dirs)?;
        self.prepare_bundle_with_fps(&dirs.code(), &manifest, state)
    }

    /// Compile one declared module from `code`. `Ok(None)` for a module that
    /// carries no wasm (a pure UI/TUI entry, which never mounts here).
    pub(super) fn prepare_one_module(
        &self,
        code: &std::path::Path,
        manifest: &BundleManifest,
        module: &ModuleManifest,
        module_approved: &[DangerousPermission],
    ) -> Result<Option<Arc<dyn crate::wasm::BusModule>>, String> {
        let Some(wasm) = module.wasm.as_deref() else {
            return Ok(None);
        };
        let perms = module.effective_permissions(module_approved);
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

    fn scan_bundle_entries(&self) -> Vec<(String, Result<BundleState, String>)> {
        let root = BundleDirs::bundles_root(&self.context.paths);
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let dirs = BundleDirs::new(&self.context.paths, &name);
            match BundleState::load(&dirs.state()) {
                Ok(Some(state)) => out.push((state.name.clone(), Ok(state))),
                Ok(None) => {}
                Err(err) => out.push((name, Err(err))),
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Every installed bundle with a readable, current-format state record.
    pub fn list(&self) -> Result<Vec<BundleState>, String> {
        Ok(self
            .scan_bundle_entries()
            .into_iter()
            .filter_map(|(_, res)| res.ok())
            .collect())
    }

    pub(super) fn installed_manifest(&self, dirs: &BundleDirs) -> Result<BundleManifest, String> {
        let path = dirs.code().join(archive::MANIFEST);
        let raw =
            std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        BundleManifest::parse(&raw)
    }

    /// Every installed bundle as a client reads it: the record joined with the
    /// manifest in `code/`. Unreadable or outdated `state.json` records still
    /// surface as disabled views carrying `last_error` so users can inspect,
    /// reinstall, or remove them without poisoning healthy bundles.
    pub fn list_views(&self) -> Result<Vec<BundleView>, String> {
        Ok(self
            .scan_bundle_entries()
            .into_iter()
            .map(|(name, res)| match res {
                Ok(state) => self.view_of(state),
                Err(err) => self.broken_state_view(&name, err),
            })
            .collect())
    }

    fn broken_state_view(&self, name: &str, err: String) -> BundleView {
        let dirs = BundleDirs::new(&self.context.paths, name);
        let version = read_json_string_field(&dirs.state(), "version")
            .or_else(|| read_json_string_field(&dirs.code().join(archive::MANIFEST), "version"))
            .unwrap_or_default();
        BundleView {
            name: name.to_string(),
            version,
            enabled: false,
            pending_modules: BTreeMap::new(),
            modules: Vec::new(),
            disabled_modules: Vec::new(),
            module_views: Vec::new(),
            essential: false,
            order: 0,
            source: BundleSource::default(),
            installed_at: String::new(),
            last_error: Some(err),
        }
    }

    fn view_of(&self, state: BundleState) -> BundleView {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        match self.installed_manifest(&dirs) {
            Ok(manifest) => {
                let pending_modules = bundle_pending_permissions(&manifest, &state);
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
                        enabled: module_effectively_enabled(module, &state),
                        disabled: disabled_modules.contains(&module.name),
                        declared: module.permissions.dangerous.clone(),
                        approved: module_approved_permissions(module, &state),
                        pending: module_pending_permissions(module, &state),
                        has_wasm: module.wasm.is_some(),
                        has_ui: module.ui.is_some(),
                        has_tui: module.tui.is_some(),
                    })
                    .collect();
                BundleView {
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    enabled: bundle_has_active_modules(&manifest, &state),
                    pending_modules,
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
                enabled: false,
                pending_modules: BTreeMap::new(),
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
            &BTreeMap::new(),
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

fn grant_module_approvals(
    state: &mut BundleState,
    module: &ModuleManifest,
    perms: &[DangerousPermission],
) -> bool {
    if perms.is_empty() {
        return false;
    }
    let mut changed = false;
    let entry = state
        .module_approvals
        .entry(module.name.clone())
        .or_default();
    for permission in perms {
        if module.permissions.dangerous.contains(permission) && !entry.contains(permission) {
            entry.push(*permission);
            changed = true;
        }
    }
    if entry.is_empty() {
        state.module_approvals.remove(&module.name);
    }
    changed
}

fn format_pending_modules_error(bundle_name: &str, pending: &ModuleApprovalMap) -> String {
    let parts: Vec<String> = pending
        .iter()
        .map(|(module, perms)| format!("{module}: {}", names(perms).join(", ")))
        .collect();
    format!(
        "bundle `{bundle_name}` declares dangerous permissions nobody approved ({})",
        parts.join("; ")
    )
}

fn read_json_string_field(path: &std::path::Path, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get(key).and_then(|v| v.as_str()).map(str::to_string)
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
            .set_module_enabled(&bus, "toggle-demo", "ui-a", false, &[])
            .await
            .expect("disable one module");
        assert!(report.enabled, "the bundle itself stays on: {report:?}");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(saved.disabled_modules, vec!["ui-a".to_string()]);
        assert_eq!(saved.module_orders.get("ui-a"), Some(&5));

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
        assert!(!view_a.enabled && view_a.disabled && view_a.has_ui && !view_a.has_wasm);
        let view_b = view
            .module_views
            .iter()
            .find(|module| module.name == "ui-b")
            .expect("ui-b view");
        assert!(view_b.enabled, "the sibling module is untouched");

        // Disabling again is idempotent, not an error and not a duplicate.
        loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", false, &[])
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
            .set_module_enabled(&bus, "toggle-demo", "ui-a", false, &[])
            .await
            .expect("essential core modules are not locked");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(saved.disabled_modules, vec!["ui-a".to_string()]);

        loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", true, &[])
            .await
            .expect("and back on");
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert!(saved.disabled_modules.is_empty());
    }

    #[tokio::test]
    async fn enabling_a_module_works_independently_when_siblings_are_disabled_or_pending() {
        let (home, loader, _orchestrator, bus) = harness();
        let mut manifest = two_module_manifest(false, "extension");
        manifest["modules"][0]["permissions"] = serde_json::json!({ "dangerous": ["host_fs"] });
        let dirs = seed_bundle(home.path(), "toggle-demo", manifest, |state| {
            state.disabled_modules = vec!["ui-a".to_string(), "ui-b".to_string()];
        });
        // Enabling ui-a without approving its declared permission fails.
        let err = loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", true, &[])
            .await
            .expect_err("pending approval blocks ui-a");
        assert!(err.contains("nobody approved"), "{err}");

        // Enabling ui-b (zero permissions) succeeds independently even though ui-a is disabled and pending.
        let report = loader
            .set_module_enabled(&bus, "toggle-demo", "ui-b", true, &[])
            .await
            .expect("zero-perm sibling enables independently");
        assert!(report.enabled);
        assert_eq!(
            report.pending.get("ui-a"),
            Some(&vec![DangerousPermission::HostFs])
        );

        // Approving and enabling ui-a via set_module_enabled clears its pending state.
        let report = loader
            .set_module_enabled(
                &bus,
                "toggle-demo",
                "ui-a",
                true,
                &[DangerousPermission::HostFs],
            )
            .await
            .expect("per-module approval activates ui-a");
        assert!(report.pending.is_empty());
        let saved = BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state exists");
        assert_eq!(
            saved.module_approvals.get("ui-a"),
            Some(&vec![DangerousPermission::HostFs])
        );
        assert!(saved.disabled_modules.is_empty());
    }

    #[tokio::test]
    async fn enabling_a_module_with_pending_permissions_is_refused() {
        let (home, loader, _orchestrator, bus) = harness();
        let mut manifest = two_module_manifest(false, "extension");
        manifest["modules"][0]["permissions"] = serde_json::json!({ "dangerous": ["host_fs"] });
        let dirs = seed_bundle(home.path(), "toggle-demo", manifest, |state| {
            state.disabled_modules = vec!["ui-a".to_string()];
        });

        let err = loader
            .set_module_enabled(&bus, "toggle-demo", "ui-a", true, &[])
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
            .set_module_enabled(&bus, "toggle-demo", "nope", false, &[])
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
            .set_enabled(&bus, "broken-demo", false, &BTreeMap::new())
            .await
            .expect("disabling a broken bundle succeeds");
        assert!(!disabled.enabled);
        assert_eq!(disabled.last_error, None);
        let saved_disabled = BundleState::load(&dirs.state()).unwrap().unwrap();
        assert_eq!(
            saved_disabled.disabled_modules,
            vec!["broken-mod".to_string()]
        );
        assert_eq!(saved_disabled.last_error, None);

        let reenabled = loader
            .set_enabled(&bus, "broken-demo", true, &BTreeMap::new())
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
        assert!(saved_enabled.disabled_modules.is_empty());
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
            .set_enabled(&bus, "broken-demo", false, &BTreeMap::new())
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

    #[tokio::test]
    async fn outdated_state_format_is_listed_as_incompatible_isolated_from_sync_and_removable() {
        let (home, loader, _orchestrator, bus) = harness();
        seed_bundle(
            home.path(),
            "toggle-demo",
            two_module_manifest(false, "extension"),
            |_| {},
        );
        let legacy_dirs = BundleDirs::new(&RidePaths::new(home.path()), "legacy-demo");
        std::fs::create_dir_all(legacy_dirs.code()).unwrap();
        std::fs::write(
            legacy_dirs.state(),
            r#"{"format":1,"name":"legacy-demo","version":"0.0.9","enabled":true,"approved":[]}"#,
        )
        .unwrap();

        assert_eq!(loader.list().unwrap().len(), 1);
        let manifest = loader.client_manifest().expect("healthy sync succeeds");
        assert_eq!(manifest.modules.len(), 2);
        assert!(manifest.modules.iter().all(|m| m.bundle == "toggle-demo"));

        let views = loader.list_views().expect("views isolate outdated bundle");
        assert_eq!(views.len(), 2);
        let legacy = views
            .iter()
            .find(|v| v.name == "legacy-demo")
            .expect("outdated bundle is listed");
        assert!(!legacy.enabled);
        assert_eq!(legacy.version, "0.0.9");
        assert!(
            legacy
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("incompatible state format 1")),
            "{legacy:?}"
        );

        loader
            .remove(&bus, "legacy-demo", false)
            .await
            .expect("outdated bundle can be removed cleanly");
        let after = loader.list_views().unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "toggle-demo");
    }
}
