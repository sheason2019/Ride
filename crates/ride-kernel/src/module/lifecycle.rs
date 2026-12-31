//! Module package lifecycle management: enable/disable, removal, boot mounting,
//! offline rollback, CAS GC, and flat `ModuleView` listings.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::archive;
use super::cas::{BlobCas, OciAssetIndex};
use super::deps::{DependencyPlan, compute_dependency_plan, effective_required_dep_ids};
use super::install::{ExplicitMode, ModuleLoader, ModuleReport, StagedBatchEntry};
use super::layout::stage_from_cas;
use super::oci_contract::{
    MAX_CONFIG_BYTES, OciLayerRole, parse_and_validate_manifest, parse_sha256_digest,
    validate_module_package, validate_wasm_config,
};
use super::state::{ModuleSource, ModuleState};
use super::{CanonicalId, ModuleDirs, ModuleView, storage_key};

use super::install_helpers::{PrepareJob, PreparedModuleWithFp, prepare_jobs_parallel};
use crate::identity::parse_channel_pattern;
use crate::permissions::{
    PermissionDecision, PermissionDefinitionView, builtin_kernel_definitions,
};
use crate::wasm::{ModuleKey, ModuleManifest};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

impl ModuleLoader {
    /// Collects built-in kernel permission definitions plus every installed
    /// module's declared AsyncAPI authority channels.
    pub fn list_permission_definitions(&self) -> Result<Vec<PermissionDefinitionView>, String> {
        let mut defs = builtin_kernel_definitions();
        for (_, manifest) in self.scan_module_records() {
            if let Some(m) = manifest {
                defs.extend(super::module_defined_permissions(&m));
            }
        }
        Ok(defs)
    }

    /// Updates one persisted `(module, permission)` decision and applies it
    /// immediately on the live Bus (all permissions take effect dynamically
    /// without restarting the module).
    pub async fn set_permission_grant(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        id: &str,
        permission: &str,
        decision: PermissionDecision,
    ) -> Result<ModuleReport, String> {
        let _serialized = self.lock.lock().await;
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let canonical_perm = parse_channel_pattern(permission)?;
        let dirs = ModuleDirs::new(&self.context.paths, id);
        let mut state = ModuleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs)?;
        if !manifest.declares_external_channel(&canonical_perm) {
            return Err(format!(
                "module `{id}` does not declare permission `{canonical_perm}`"
            ));
        }
        state.permission_grants.insert(canonical_perm, decision);
        state.save(&dirs.state())?;
        let effective = state.permission_grants.clone();
        bus.replace_module_grants(&ModuleKey::new(id), effective);
        self.bump_generation();

        let plan = self.current_dependency_plan();
        let effective_enabled = plan.active_ids.contains(id);
        let mut report = self.report(
            &manifest,
            effective_enabled,
            plan.warnings.get(id).cloned().unwrap_or_default(),
        );
        report.last_error = ModuleState::load(&dirs.state())?.and_then(|s| s.last_error);
        Ok(report)
    }

    /// Switch an installed module package on or off, optionally granting approvals.
    pub async fn set_enabled(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        id: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<ModuleReport, String> {
        let _serialized = self.lock.lock().await;
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = ModuleDirs::new(&self.context.paths, id);
        let mut state = ModuleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs);
        if !enabled {
            return self.disable_module(bus, &dirs, state, manifest).await;
        }
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(err) => {
                state.disabled = false;
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                return Ok(ModuleReport {
                    id: state.id,
                    version: state.version,
                    installed: true,
                    enabled: true,
                    warnings: Vec::new(),
                    last_error: Some(err),
                });
            }
        };

        let mut state_changed = grant_permissions(&mut state, &manifest, approve);
        if state.disabled {
            state.disabled = false;
            state_changed = true;
        }
        if state.last_error.is_some() {
            state.last_error = None;
            state_changed = true;
        }
        if state_changed {
            state.save(&dirs.state())?;
        }

        self.reconcile_runtime(bus).await;
        let updated_state = ModuleState::load(&dirs.state())?.unwrap_or(state);
        let plan = self.current_dependency_plan();
        let effective_enabled = plan.active_ids.contains(id);
        let mut warnings = plan.warnings.get(id).cloned().unwrap_or_default();
        if let Some(msg) = plan.blocked.get(id) {
            warnings.push(msg.clone());
        }
        let mut report = self.report(&manifest, effective_enabled, warnings);
        report.last_error = updated_state.last_error;
        Ok(report)
    }

    async fn disable_module(
        &self,
        bus: &crate::wasm::Bus,
        dirs: &ModuleDirs,
        mut state: ModuleState,
        manifest: Result<ModuleManifest, String>,
    ) -> Result<ModuleReport, String> {
        state.disabled = true;
        state.last_error = None;
        state.save(&dirs.state())?;
        self.reconcile_runtime(bus).await;
        Ok(match &manifest {
            Ok(manifest) => self.report(manifest, false, Vec::new()),
            Err(_) => ModuleReport {
                id: state.id,
                version: state.version,
                installed: true,
                enabled: false,
                warnings: Vec::new(),
                last_error: None,
            },
        })
    }

    /// Uninstall a module package, deleting `modules/<storage_key>/`. Sandbox data
    /// at `sandboxes/<storage_key>/` survives unless `purge`.
    pub async fn remove(
        &self,
        bus: &crate::wasm::Bus,
        id: &str,
        purge: bool,
    ) -> Result<(), String> {
        let _serialized = self.lock.lock().await;
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = ModuleDirs::new(&self.context.paths, id);
        if !dirs.state().is_file() && !dirs.code().is_dir() {
            return Err(format!("module package `{id}` is not installed"));
        }
        // Unmount transitive dependents before unmounting this module so teardown stays ordered.
        let records = self.scan_module_records();
        let refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
            records.iter().map(|(s, m)| (s, m.as_ref())).collect();
        let plan = compute_dependency_plan(&refs);
        let mut reverse_edges: HashMap<&str, Vec<&str>> = HashMap::new();
        let dep_lists: Vec<(String, Vec<String>)> = records
            .iter()
            .filter_map(|(state, manifest)| {
                manifest
                    .as_ref()
                    .map(|m| (state.id.clone(), effective_required_dep_ids(m, &refs)))
            })
            .collect();
        for (state_id, deps) in &dep_lists {
            for dep_id in deps {
                reverse_edges
                    .entry(dep_id.as_str())
                    .or_default()
                    .push(state_id.as_str());
            }
        }
        let mut affected: HashSet<&str> = HashSet::from([id]);
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            if let Some(children) = reverse_edges.get(cur) {
                for &child in children {
                    if affected.insert(child) {
                        stack.push(child);
                    }
                }
            }
        }
        for target_id in plan.start_order.iter().rev() {
            if target_id != id && affected.contains(target_id.as_str()) {
                unmount_module_id(bus, target_id).await?;
                self.clear_module_fingerprint(target_id);
            }
        }
        unmount_module_id(bus, id).await?;
        self.clear_module_fingerprint(id);
        let _ = std::fs::remove_dir_all(&dirs.root);
        if purge {
            let _ = std::fs::remove_dir_all(self.context.paths.module_sandbox(id));
            let _ = std::fs::remove_file(self.context.paths.module_storage_file(id));
        }
        self.prune_orphan_dependencies(bus).await;
        self.reconcile_runtime(bus).await;
        Ok(())
    }

    pub(super) fn scan_module_records(&self) -> Vec<(ModuleState, Option<ModuleManifest>)> {
        self.scan_module_entries()
            .into_iter()
            .filter_map(|(_, res)| res.ok())
            .map(|state| {
                let dirs = ModuleDirs::new(&self.context.paths, &state.id);
                let manifest = dirs
                    .code()
                    .join(archive::MANIFEST)
                    .is_file()
                    .then(|| match self.installed_manifest(&dirs) {
                        Ok(m) => Some(m),
                        Err(err) => {
                            eprintln!(
                                "warning: skipping unreadable manifest for `{}`: {err}",
                                state.id
                            );
                            None
                        }
                    })
                    .flatten();
                (state, manifest)
            })
            .collect()
    }

    pub(super) fn current_dependency_plan(&self) -> DependencyPlan {
        let records = self.scan_module_records();
        let refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
            records.iter().map(|(s, m)| (s, m.as_ref())).collect();
        compute_dependency_plan(&refs)
    }

    /// Reconciles live mounted WASM modules against the current dependency graph:
    /// unmounts inactive/blocked modules in reverse topological order (dependents first),
    /// compiles any uncached active modules in parallel, then mounts active modules
    /// in strict topological order (dependencies first).
    /// Caller must hold `self.lock`.
    pub(super) async fn reconcile_runtime(&self, bus: &crate::wasm::Bus) {
        self.reconcile_runtime_with_prepared(bus, HashMap::new())
            .await;
    }

    pub(super) async fn reconcile_runtime_with_prepared(
        &self,
        bus: &crate::wasm::Bus,
        mut precompiled: HashMap<String, PreparedModuleWithFp>,
    ) {
        let records = self.scan_module_records();
        let refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
            records.iter().map(|(s, m)| (s, m.as_ref())).collect();
        let dep_map: HashMap<String, Vec<String>> = records
            .iter()
            .filter_map(|(s, m)| {
                m.as_ref()
                    .map(|m| (s.id.clone(), effective_required_dep_ids(m, &refs)))
            })
            .collect();
        let plan = compute_dependency_plan(&refs);
        let by_id: HashMap<String, (ModuleState, Option<ModuleManifest>)> = records
            .into_iter()
            .map(|(s, m)| (s.id.clone(), (s, m)))
            .collect();

        // 1. Unmount inactive or dependency-blocked modules in reverse topological order.
        for id in plan.start_order.iter().rev() {
            if !plan.active_ids.contains(id) && bus.is_mounted(id) {
                let _ = unmount_module_id(bus, id).await;
                self.clear_module_fingerprint(id);
            }
        }

        // 2. Partition active modules into already-current, precompiled, and needing AOT compile.
        let mut failed: HashSet<String> = HashSet::new();
        let mut expected_fps: HashMap<String, String> = HashMap::new();
        let mut ready_modules: HashMap<String, PreparedModuleWithFp> = HashMap::new();
        let mut jobs: Vec<PrepareJob> = Vec::new();
        for id in &plan.start_order {
            if !plan.active_ids.contains(id) {
                continue;
            }
            let Some((state, Some(manifest))) = by_id.get(id) else {
                continue;
            };
            if manifest.wasm.is_none() {
                continue;
            }
            let dirs = ModuleDirs::new(&self.context.paths, id);
            let effective = state.permission_grants.clone();
            let fp = match self.module_fingerprint_full(&dirs.code(), manifest) {
                Ok(fp) => fp,
                Err(err) => {
                    let _ = unmount_module_id(bus, id).await;
                    self.clear_module_fingerprint(id);
                    self.record_module_error(id, Some(err));
                    failed.insert(id.clone());
                    continue;
                }
            };
            if self.has_matching_fingerprint(id, &fp) && bus.is_mounted(id) {
                bus.replace_module_grants(&ModuleKey::new(id), effective);
                continue;
            }
            expected_fps.insert(id.clone(), fp.clone());
            if let Some(pre) = precompiled.remove(id)
                && pre.1 == fp
            {
                ready_modules.insert(id.clone(), pre);
                continue;
            }
            jobs.push(PrepareJob {
                id: id.clone(),
                code_dir: dirs.code(),
                manifest: manifest.clone(),
                grants: effective,
            });
        }

        // 3. Compile all uncached active modules in parallel off the async runtime.
        let mut compiled = if jobs.is_empty() {
            HashMap::new()
        } else {
            let job_ids: Vec<String> = jobs.iter().map(|j| j.id.clone()).collect();
            let ctx = self.context.clone();
            match tokio::task::spawn_blocking(move || prepare_jobs_parallel(&ctx, jobs)).await {
                Ok(results) => results,
                Err(err) => {
                    let msg = format!("module compile worker failed: {err}");
                    job_ids
                        .into_iter()
                        .map(|id| (id, Err(msg.clone())))
                        .collect()
                }
            }
        };

        // 4. Mount active modules in strict topological order, cascading failures.
        for id in &plan.start_order {
            if !plan.active_ids.contains(id) {
                continue;
            }
            let dep_failed = dep_map
                .get(id)
                .is_some_and(|deps| deps.iter().any(|d| failed.contains(d)));
            if dep_failed {
                if bus.is_mounted(id) {
                    let _ = unmount_module_id(bus, id).await;
                    self.clear_module_fingerprint(id);
                }
                failed.insert(id.clone());
                continue;
            }
            let Some(fp) = expected_fps.remove(id) else {
                continue;
            };
            let prepared = if let Some((module, _)) = ready_modules.remove(id) {
                module
            } else {
                match compiled.remove(id) {
                    Some(Ok(Some((module, _)))) => module,
                    Some(Ok(None)) => continue,
                    Some(Err(err)) => {
                        let _ = unmount_module_id(bus, id).await;
                        self.clear_module_fingerprint(id);
                        self.record_module_error(id, Some(err));
                        failed.insert(id.clone());
                        continue;
                    }
                    None => {
                        let _ = unmount_module_id(bus, id).await;
                        self.clear_module_fingerprint(id);
                        self.record_module_error(
                            id,
                            Some("module compile worker cancelled".into()),
                        );
                        failed.insert(id.clone());
                        continue;
                    }
                }
            };
            let activation = if bus.is_mounted(id) {
                bus.swap(id, prepared).await
            } else {
                bus.mount(prepared).await.map(|_| ())
            };
            match activation {
                Ok(()) => {
                    if bus.is_mounted(id) {
                        self.record_mounted_fingerprint(id, fp);
                    }
                    self.record_module_error(id, None);
                }
                Err(err) => {
                    let _ = unmount_module_id(bus, id).await;
                    self.clear_module_fingerprint(id);
                    self.record_module_error(id, Some(err));
                    failed.insert(id.clone());
                }
            }
        }
        self.bump_generation();
        self.prune_cwasm_cache();
    }

    pub(crate) fn record_module_error(&self, id: &str, error: Option<String>) {
        let dirs = ModuleDirs::new(&self.context.paths, id);
        if let Ok(Some(mut state)) = ModuleState::load(&dirs.state())
            && state.last_error != error
        {
            state.last_error = error;
            let _ = state.save(&dirs.state());
        }
    }

    pub fn mount_installed(&self, orchestrator: &crate::wasm::Orchestrator) -> Result<(), String> {
        let bus = orchestrator.bus();
        let mut broken = Vec::new();
        let mut records: Vec<(ModuleState, Option<ModuleManifest>)> = Vec::new();
        for (id, entry) in self.scan_module_entries() {
            match entry {
                Ok(state) => {
                    let dirs = ModuleDirs::new(&self.context.paths, &state.id);
                    let manifest = if dirs.code().join(archive::MANIFEST).is_file() {
                        match self.installed_manifest(&dirs) {
                            Ok(m) => Some(m),
                            Err(err) => {
                                eprintln!("module `{}` did not mount: {err}", state.id);
                                self.record_module_error(&state.id, Some(err.clone()));
                                broken.push(format!("{}: {err}", state.id));
                                None
                            }
                        }
                    } else {
                        None
                    };
                    records.push((state, manifest));
                }
                Err(err) => {
                    eprintln!("module `{id}` did not mount: {err}");
                    broken.push(format!("{id}: {err}"));
                }
            }
        }
        // Clear stale runtime errors in memory before planning boot so transient
        // previous-run errors get a clean retry on restart in topological order.
        for (state, manifest) in &mut records {
            if manifest.is_some() {
                state.last_error = None;
            }
        }
        let plan_refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
            records.iter().map(|(s, m)| (s, m.as_ref())).collect();
        let dep_map: HashMap<String, Vec<String>> = records
            .iter()
            .filter_map(|(s, m)| {
                m.as_ref()
                    .map(|m| (s.id.clone(), effective_required_dep_ids(m, &plan_refs)))
            })
            .collect();
        let plan = compute_dependency_plan(&plan_refs);
        let jobs: Vec<PrepareJob> = records
            .into_iter()
            .filter_map(|(state, manifest)| {
                if !plan.active_ids.contains(&state.id) || state.disabled {
                    return None;
                }
                let manifest = manifest?;
                manifest.wasm.as_deref()?;
                let dirs = ModuleDirs::new(&self.context.paths, &state.id);
                Some(PrepareJob {
                    id: state.id,
                    code_dir: dirs.code(),
                    manifest,
                    grants: state.permission_grants,
                })
            })
            .collect();
        let mut prepared_by_id = prepare_jobs_parallel(&self.context, jobs);

        // Mount strictly in topological dependency order, cascading mount failures.
        let mut failed: HashSet<String> = HashSet::new();
        for id in &plan.start_order {
            if !plan.active_ids.contains(id) {
                continue;
            }
            if dep_map
                .get(id)
                .is_some_and(|deps| deps.iter().any(|d| failed.contains(d)))
            {
                failed.insert(id.clone());
                continue;
            }
            let Some(outcome) = prepared_by_id.remove(id) else {
                continue;
            };
            match outcome {
                Ok(Some((module, fp))) => {
                    if let Err(err) = bus.mount_local(module) {
                        self.record_module_error(id, Some(err.clone()));
                        bus.remove_module_local(id);
                        self.clear_module_fingerprint(id);
                        broken.push(format!("{id}: {err}"));
                        failed.insert(id.clone());
                    } else {
                        self.record_mounted_fingerprint(id, fp);
                        self.record_module_error(id, None);
                    }
                }
                Ok(None) => {
                    self.record_module_error(id, None);
                }
                Err(err) => {
                    eprintln!("module `{id}` did not mount: {err}");
                    self.record_module_error(id, Some(err.clone()));
                    broken.push(format!("{id}: {err}"));
                    failed.insert(id.clone());
                }
            }
        }
        self.prune_cwasm_cache();
        if broken.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "{} of the installed modules did not mount: {}",
                broken.len(),
                broken.join("; ")
            ))
        }
    }

    pub(super) fn scan_module_entries(&self) -> Vec<(String, Result<ModuleState, String>)> {
        let root = ModuleDirs::modules_root(&self.context.paths);
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if dir_name.starts_with('.') {
                continue;
            }
            let dirs = ModuleDirs::from_dir_name(&self.context.paths, &dir_name);
            match ModuleState::load(&dirs.state()) {
                Ok(Some(state)) => {
                    if storage_key(&state.id) != dir_name {
                        out.push((
                            state.id.clone(),
                            Err(format!(
                                "module `{}` directory key `{dir_name}` does not match expected `{}`",
                                state.id,
                                storage_key(&state.id)
                            )),
                        ));
                    } else {
                        out.push((state.id.clone(), Ok(state)));
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    let fallback_id =
                        read_json_string_field(&dirs.state(), "id").unwrap_or(dir_name);
                    out.push((fallback_id, Err(err)));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn list(&self) -> Result<Vec<ModuleState>, String> {
        Ok(self
            .scan_module_entries()
            .into_iter()
            .filter_map(|(_, res)| res.ok())
            .collect())
    }

    pub(crate) fn installed_manifest(&self, dirs: &ModuleDirs) -> Result<ModuleManifest, String> {
        let path = dirs.code().join(archive::MANIFEST);
        let raw =
            std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        ModuleManifest::parse(&raw)
    }

    pub fn list_views(&self) -> Result<Vec<ModuleView>, String> {
        let scanned = self.scan_module_entries();
        let mut valid_records: Vec<(ModuleState, Option<ModuleManifest>)> = Vec::new();
        let mut parsed_entries = Vec::with_capacity(scanned.len());
        let mut all_defs = builtin_kernel_definitions();
        for (id, res) in scanned {
            match res {
                Ok(state) => {
                    let dirs = ModuleDirs::new(&self.context.paths, &state.id);
                    let manifest_res = self.installed_manifest(&dirs);
                    let manifest_opt = manifest_res.as_ref().ok().cloned();
                    if let Some(m) = &manifest_opt {
                        all_defs.extend(super::module_defined_permissions(m));
                    }
                    valid_records.push((state.clone(), manifest_opt));
                    parsed_entries.push(Ok((state, manifest_res)));
                }
                Err(err) => parsed_entries.push(Err((id, err))),
            }
        }
        let plan_refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
            valid_records.iter().map(|(s, m)| (s, m.as_ref())).collect();
        let plan = compute_dependency_plan(&plan_refs);

        Ok(parsed_entries
            .into_iter()
            .map(|entry| match entry {
                Ok((state, manifest_res)) => self.view_of(state, manifest_res, &plan, &all_defs),
                Err((id, err)) => self.broken_state_view(&id, err),
            })
            .collect())
    }

    fn broken_state_view(&self, id: &str, err: String) -> ModuleView {
        let dirs = ModuleDirs::new(&self.context.paths, id);
        let version = read_json_string_field(&dirs.state(), "version")
            .or_else(|| read_json_string_field(&dirs.code().join(archive::MANIFEST), "version"))
            .unwrap_or_default();
        ModuleView {
            id: id.to_string(),
            storage_key: storage_key(id),
            version,
            protocol: String::new(),
            shells: std::collections::BTreeMap::new(),
            enabled: false,
            disabled: false,
            explicit: true,
            defined_permissions: Vec::new(),
            required_permissions: Vec::new(),
            has_wasm: false,
            has_assets: false,
            essential: false,
            order: 0,
            source: ModuleSource::default(),
            installed_at: String::new(),
            warnings: Vec::new(),
            last_error: Some(err),
        }
    }

    fn view_of(
        &self,
        state: ModuleState,
        manifest_res: Result<ModuleManifest, String>,
        plan: &DependencyPlan,
        all_defs: &[PermissionDefinitionView],
    ) -> ModuleView {
        match manifest_res {
            Ok(manifest) => {
                let effective_enabled = plan.active_ids.contains(&manifest.id);
                let last_error = state
                    .last_error
                    .clone()
                    .or_else(|| plan.blocked.get(&manifest.id).cloned());
                ModuleView {
                    id: manifest.id.clone(),
                    storage_key: storage_key(&manifest.id),
                    version: manifest.version.clone(),
                    protocol: manifest.protocol.clone(),
                    shells: manifest.shells.clone(),
                    enabled: effective_enabled,
                    disabled: state.disabled,
                    explicit: state.explicit,
                    defined_permissions: super::module_defined_permissions(&manifest),
                    required_permissions: super::module_grant_views(&manifest, &state, all_defs),
                    has_wasm: manifest.wasm.is_some(),
                    has_assets: manifest.assets.is_some(),
                    essential: manifest.essential,
                    order: 0,
                    source: state.source.clone(),
                    installed_at: state.installed_at.clone(),
                    warnings: plan.warnings.get(&manifest.id).cloned().unwrap_or_default(),
                    last_error,
                }
            }
            Err(err) => ModuleView {
                id: state.id.clone(),
                storage_key: storage_key(&state.id),
                version: state.version.clone(),
                protocol: String::new(),
                shells: std::collections::BTreeMap::new(),
                enabled: false,
                disabled: state.disabled,
                explicit: state.explicit,
                defined_permissions: Vec::new(),
                required_permissions: Vec::new(),
                has_wasm: false,
                has_assets: false,
                essential: false,
                order: 0,
                source: state.source.clone(),
                installed_at: state.installed_at.clone(),
                warnings: Vec::new(),
                last_error: Some(state.last_error.unwrap_or(err)),
            },
        }
    }

    /// Roll back an OCI-installed module offline using its recorded `last_good_digest`
    /// and local host CAS blobs (zero network calls).
    pub async fn rollback(&self, bus: &crate::wasm::Bus, id: &str) -> Result<ModuleReport, String> {
        let _serialized = self.lock.lock().await;
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = ModuleDirs::new(&self.context.paths, id);
        let state = ModuleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        let (reference, prev_digest) = match &state.source {
            ModuleSource::Oci {
                reference,
                last_good_digest: Some(prev),
                ..
            } => (reference.clone(), prev.clone()),
            ModuleSource::Oci { .. } => {
                return Err(format!(
                    "module `{id}` has no previous OCI revision to roll back to"
                ));
            }
            _ => {
                return Err(format!(
                    "module `{id}` was not installed from an OCI source"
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
        validate_wasm_config(&validated, &config_bytes)?;
        let mut metadata_digest = String::new();
        let mut metadata_bytes = None;
        for layer in &validated.layers {
            if !cas.has_verified(&layer.digest_hex, Some(layer.size)) {
                return Err(format!(
                    "cannot roll back `{id}` offline: CAS blob `{}` is missing",
                    layer.title
                ));
            }
            if layer.role == OciLayerRole::ModuleMetadata {
                let bytes = cas
                    .read_verified(&layer.digest_hex)?
                    .ok_or_else(|| "missing previous metadata layer".to_string())?;
                if bytes.len() > MAX_CONFIG_BYTES {
                    return Err("previous metadata layer exceeds size limit".into());
                }
                metadata_digest = format!("sha256:{}", layer.digest_hex);
                metadata_bytes = Some(bytes);
            }
        }
        let manifest = validate_module_package(&validated, metadata_bytes.as_deref())?;
        let staging = stage_from_cas(&self.context.paths, &cas, &validated, &manifest)?;
        let source = ModuleSource::Oci {
            reference,
            digest: prev_digest,
            config_digest: format!("sha256:{}", validated.config_digest),
            metadata_digest,
            last_good_digest: None,
        };
        let mut precompiled = HashMap::new();
        let mut report = self
            .commit_staged_entry_deferred(
                bus,
                StagedBatchEntry {
                    manifest: manifest.clone(),
                    staging_dir: staging,
                    source,
                    expected_id: Some(id.to_string()),
                    explicit: ExplicitMode::Preserve,
                    preserve_last_good: false,
                },
                &[],
                true,
                None,
                &mut precompiled,
            )
            .await?;
        self.prune_orphan_dependencies(bus).await;
        self.reconcile_runtime_with_prepared(bus, precompiled).await;
        let plan = self.current_dependency_plan();
        report.enabled = plan.active_ids.contains(&manifest.id);
        Ok(report)
    }

    pub async fn gc_blobs(&self) -> Result<GcReport, String> {
        let _serialized = self.lock.lock().await;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let mut kept = HashSet::new();
        for state in self.list()? {
            let dirs = ModuleDirs::new(&self.context.paths, &state.id);
            if let Some(assets) = OciAssetIndex::try_load(&dirs.code())? {
                if let Some(blob) = assets.wasm_blob {
                    kept.insert(blob.sha256);
                }
                if let Some(blob) = assets.assets_layer {
                    kept.insert(blob.sha256);
                }
            }
            if let ModuleSource::Oci {
                digest,
                config_digest,
                metadata_digest,
                last_good_digest,
                ..
            } = &state.source
            {
                mark_oci_tree(&cas, digest, &mut kept)?;
                kept.insert(parse_sha256_digest(config_digest)?);
                if !metadata_digest.is_empty() {
                    kept.insert(parse_sha256_digest(metadata_digest)?);
                }
                if let Some(prev) = last_good_digest {
                    mark_oci_tree(&cas, prev, &mut kept)?;
                }
            }
        }

        super::candidates::collect_cached_candidate_digests(&self.context.paths, &mut kept)?;

        let mut report = GcReport::default();
        for (hex, size) in cas.list_digests()? {
            if kept.contains(&hex) {
                report.kept_blobs += 1;
            } else if cas.remove(&hex)? {
                report.removed_blobs += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(size);
            }
        }
        self.prune_cwasm_cache_with_extra(&kept);
        Ok(report)
    }
}

pub(super) async fn unmount_module_id(bus: &crate::wasm::Bus, id: &str) -> Result<(), String> {
    if bus.is_mounted(id) {
        bus.unmount(id).await?;
    }
    Ok(())
}

fn grant_permissions(state: &mut ModuleState, module: &ModuleManifest, perms: &[String]) -> bool {
    let mut changed = false;
    for permission in perms {
        if module.declares_external_channel(permission)
            && state.permission_grants.get(permission) != Some(&PermissionDecision::Allow)
        {
            state
                .permission_grants
                .insert(permission.clone(), PermissionDecision::Allow);
            changed = true;
        }
    }
    changed
}

pub(super) fn read_json_string_field(path: &std::path::Path, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

pub(super) fn mark_oci_tree(
    cas: &BlobCas,
    manifest_digest: &str,
    kept: &mut HashSet<String>,
) -> Result<(), String> {
    let hex = parse_sha256_digest(manifest_digest)?;
    kept.insert(hex.clone());
    let Some(bytes) = cas.read_verified(&hex)? else {
        return Ok(());
    };
    let validated = parse_and_validate_manifest(&bytes, Some(&hex))?;
    kept.insert(validated.config_digest);
    for layer in validated.layers {
        kept.insert(layer.digest_hex);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RidePaths;

    #[test]
    fn mount_installed_clears_stale_disk_last_error_on_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let id = "ghcr.io/acme/recovered-mod";
        let dirs = ModuleDirs::new(&paths, id);
        std::fs::create_dir_all(dirs.code()).unwrap();
        let manifest = serde_json::json!({
            "id": id,
            "version": "0.1.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "wasm": "network_listener.wasm"
        });
        std::fs::write(
            dirs.code().join(archive::MANIFEST),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dirs.code().join("network_listener.wasm"),
            crate::module::test_network_listener_wasm(),
        )
        .unwrap();
        let mut state = ModuleState::new(id, "0.1.0");
        state.last_error = Some("transient previous crash".into());
        state.save(&dirs.state()).unwrap();

        let loader = ModuleLoader::new(crate::module::LoaderContext::new(
            crate::WasmRuntime::new().unwrap(),
            paths,
            crate::NodeRole::Central,
        ));
        let orch = crate::wasm::Orchestrator::new();
        loader.mount_installed(&orch).expect("mount succeeds");

        let disk_state = ModuleState::load(&dirs.state()).unwrap().unwrap();
        assert_eq!(disk_state.last_error, None);
        let views = loader.list_views().unwrap();
        assert_eq!(views.len(), 1);
        assert!(views[0].enabled);
        assert_eq!(views[0].last_error, None);
    }
}
