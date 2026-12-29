//! Installing and upgrading a single-module OCI package (`1 OCI Package = 1 Module`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::archive;
use super::cas::OciAssetIndex;
use super::identity::storage_key;
pub(super) use super::install_helpers::{existing_oci_digest, grants_for};
use super::lifecycle::unmount_module_id;
use super::state::{ModuleSource, ModuleState};
use super::{
    LoaderContext, ModuleDirs, module_effectively_enabled, module_pending_permissions, sha256_hex,
};
use crate::permissions::{PermissionGrants, grants_allow, requires_wasi_reinstantiate};
use crate::wasm::ModuleManifest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExplicitMode {
    MarkExplicit,
    AsDependency,
    Preserve,
}

pub(super) struct CommitOptions<'a> {
    pub(super) source: ModuleSource,
    pub(super) expected_id: Option<&'a str>,
    pub(super) preserve_last_good: bool,
    /// Whether permissions approved for the previous version carry over.
    /// Agent-driven publishes pass `false`: new code must be re-approved.
    pub(super) inherit_approvals: bool,
    pub(super) explicit: ExplicitMode,
}

struct CommitState<'a> {
    existing: Option<&'a ModuleState>,
    permission_grants: &'a PermissionGrants,
    disabled: bool,
    explicit: bool,
    source: ModuleSource,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModuleReport {
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BatchInstallItem {
    pub spec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<ModuleReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BatchInstallReport {
    pub results: Vec<BatchInstallItem>,
    pub succeeded: usize,
    pub failed: usize,
}

const BATCH_PULL_CONCURRENCY: usize = 4;
const MAX_BATCH_INSTALL_SPECS: usize = 64;

pub struct ModuleLoader {
    pub(super) context: LoaderContext,
    pub(super) lock: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    pub(super) manifest_cache: Mutex<Option<Arc<super::distribute::PeerManifestCache>>>,
    pub(super) mounted_fingerprints: Mutex<HashMap<String, String>>,
    resource_log: Arc<crate::wasm::ResourceLogStore>,
}

impl ModuleLoader {
    pub fn new(context: LoaderContext) -> Self {
        let resource_log = Arc::new(crate::wasm::ResourceLogStore::new(
            context.paths.resource_log(),
        ));
        Self {
            context,
            lock: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(1),
            manifest_cache: Mutex::new(None),
            mounted_fingerprints: Mutex::new(HashMap::new()),
            resource_log,
        }
    }

    pub(crate) fn resource_log(&self) -> Arc<crate::wasm::ResourceLogStore> {
        Arc::clone(&self.resource_log)
    }

    /// Computes a deterministic fingerprint for the mounted WASM instance.
    /// Includes WASI-instantiation-affecting grants (`host/kernel:fs`,
    /// `host/kernel:env`) while allowing non-WASI runtime grants to update in
    /// place without restarting the module.
    pub(super) fn module_fingerprint_with_sha(
        module: &ModuleManifest,
        grants: &PermissionGrants,
        wasm_sha: &str,
        assets_sha: Option<&str>,
    ) -> Result<String, String> {
        let mod_json = serde_json::to_vec(module).map_err(|err| err.to_string())?;
        let effective = module.effective_grants(grants);
        let mut wasi_perms: Vec<&str> = effective
            .keys()
            .filter(|perm| requires_wasi_reinstantiate(perm) && grants_allow(&effective, perm))
            .map(String::as_str)
            .collect();
        wasi_perms.sort_unstable();
        wasi_perms.dedup();
        let combined = serde_json::json!({
            "wasm": wasm_sha,
            "assets": assets_sha,
            "module": String::from_utf8_lossy(&mod_json),
            "wasi_perms": wasi_perms,
        });
        Ok(sha256_hex(combined.to_string().as_bytes()))
    }

    pub(super) fn module_fingerprint_full(
        &self,
        code: &Path,
        module: &ModuleManifest,
        grants: &PermissionGrants,
    ) -> Result<String, String> {
        let Some(wasm) = module.wasm.as_deref() else {
            return Ok(String::new());
        };
        let wasm_rel = archive::safe_relative(wasm)?;
        let oci_index = OciAssetIndex::load(code);
        let wasm_sha = if let Some(blob_ref) =
            oci_index.as_ref().and_then(|idx| idx.wasm_blob.as_ref())
        {
            blob_ref.sha256.clone()
        } else {
            let path = code.join(&wasm_rel);
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            sha256_hex(&bytes)
        };
        let assets_sha = self
            .resolve_module_assets_root(code, module, oci_index.as_ref())?
            .map(|(_, sha)| sha);
        Self::module_fingerprint_with_sha(module, grants, &wasm_sha, assets_sha.as_deref())
    }

    pub(super) fn has_matching_fingerprint(&self, id: &str, fp: &str) -> bool {
        self.mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|cur| cur == fp)
    }

    pub(super) fn record_mounted_fingerprint(&self, id: &str, fp: String) {
        self.mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), fp);
    }

    pub(super) fn clear_module_fingerprint(&self, id: &str) {
        self.mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(crate) fn bump_generation(&self) -> u64 {
        let next = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        *self
            .manifest_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        next
    }

    pub fn context(&self) -> &LoaderContext {
        &self.context
    }

    pub async fn install(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &[String],
    ) -> Result<ModuleReport, String> {
        let pkg = super::layout::load_oci_tar_bytes(archive)?;
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        let mut report = self
            .commit_staged_module(
                bus,
                &pkg.manifest,
                &staging,
                approve,
                CommitOptions {
                    source: ModuleSource::Oci {
                        reference: String::new(),
                        digest: pkg.manifest_digest,
                        config_digest: pkg.config_digest,
                        metadata_digest: pkg.metadata_digest,
                        last_good_digest: None,
                    },
                    expected_id: None,
                    preserve_last_good: true,
                    inherit_approvals: true,
                    explicit: ExplicitMode::MarkExplicit,
                },
            )
            .await?;
        self.resolve_and_install_dependencies(
            bus,
            &pkg.manifest,
            &super::deps::DepSourceContext::ArchiveOnly,
            approve,
            &mut report.warnings,
        )
        .await;
        self.prune_orphan_dependencies(bus).await;
        self.reconcile_runtime(bus).await;
        let plan = self.current_dependency_plan();
        report.enabled = plan.active_ids.contains(&pkg.manifest.id);
        super::install_helpers::append_plan_warnings(
            &mut report.warnings,
            plan.warnings.get(&pkg.manifest.id),
        );
        Ok(report)
    }

    pub async fn inspect_remote(&self, spec: &str) -> Result<super::RemoteModulePreview, String> {
        let trimmed = spec.trim();
        if !super::oci::is_oci_spec(trimmed) {
            return Err(format!(
                "`{spec}` is not an OCI reference (expected e.g. `ghcr.io/owner/repo`)"
            ));
        }
        let known_defs = self.list_permission_definitions()?;
        super::oci::inspect_remote(&self.context.paths, trimmed, &known_defs).await
    }

    pub async fn install_remote(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &[String],
    ) -> Result<ModuleReport, String> {
        let trimmed = spec.trim();
        if !super::oci::is_oci_spec(trimmed) {
            return Err(format!(
                "`{spec}` is not an OCI reference (expected e.g. `ghcr.io/owner/repo`)"
            ));
        }
        let tag_hint = super::oci::parse_oci_reference(trimmed)
            .ok()
            .and_then(|p| p.tag);
        let _serialized = self.lock.lock().await;
        let pulled = super::oci::pull_and_stage(&self.context.paths, trimmed).await?;
        let source = ModuleSource::Oci {
            reference: pulled.reference,
            digest: pulled.manifest_digest,
            config_digest: pulled.config_digest,
            metadata_digest: pulled.metadata_digest,
            last_good_digest: None,
        };
        let mut report = self
            .commit_staged_module(
                bus,
                &pulled.manifest,
                &pulled.staging_dir,
                approve,
                CommitOptions {
                    source,
                    expected_id: None,
                    preserve_last_good: true,
                    inherit_approvals: true,
                    explicit: ExplicitMode::MarkExplicit,
                },
            )
            .await?;
        self.resolve_and_install_dependencies(
            bus,
            &pulled.manifest,
            &super::deps::DepSourceContext::Remote { tag_hint },
            approve,
            &mut report.warnings,
        )
        .await;
        self.prune_orphan_dependencies(bus).await;
        self.reconcile_runtime(bus).await;
        let plan = self.current_dependency_plan();
        report.enabled = plan.active_ids.contains(&pulled.manifest.id);
        super::install_helpers::append_plan_warnings(
            &mut report.warnings,
            plan.warnings.get(&pulled.manifest.id),
        );
        Ok(report)
    }

    /// Concurrently pull multiple OCI module packages into CAS outside the loader
    /// lock, then stage, commit, and resolve dependencies under one serialized lock
    /// acquisition in two passes so intra-batch dependencies never clobber staging
    /// directories or lose their `explicit: true` mark.
    /// Permissions are never auto-approved (`approve = &[]`), so modules declaring
    /// unapproved install-time permissions remain installed in `pending` state.
    pub async fn install_remote_batch(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        specs: &[String],
    ) -> Result<BatchInstallReport, String> {
        self.install_remote_batch_with_mode(bus, specs, ExplicitMode::MarkExplicit)
            .await
    }

    async fn install_remote_batch_with_mode(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        specs: &[String],
        explicit_mode: ExplicitMode,
    ) -> Result<BatchInstallReport, String> {
        let planned = plan_batch_specs(specs)?;
        let ordered = pull_batch_slots(self.context.paths.clone(), planned).await;

        let _serialized = self.lock.lock().await;
        let mut report = BatchInstallReport {
            results: Vec::with_capacity(ordered.len()),
            succeeded: 0,
            failed: 0,
        };
        let mut committed_deps: Vec<(usize, ModuleManifest, Option<String>)> = Vec::new();

        // Pass 1: stage from CAS and commit every batch package.
        for slot in ordered {
            match slot {
                BatchPulledSlot::Failed { spec, error } => {
                    report.failed += 1;
                    report.results.push(BatchInstallItem {
                        spec,
                        report: None,
                        error: Some(error),
                    });
                }
                BatchPulledSlot::Pulled {
                    spec,
                    tag_hint,
                    cached,
                } => {
                    let pulled = match (*cached).stage(&self.context.paths) {
                        Ok(pulled) => pulled,
                        Err(_) => {
                            match super::oci::pull_and_stage(&self.context.paths, &spec).await {
                                Ok(pulled) => pulled,
                                Err(error) => {
                                    report.failed += 1;
                                    report.results.push(BatchInstallItem {
                                        spec,
                                        report: None,
                                        error: Some(error),
                                    });
                                    continue;
                                }
                            }
                        }
                    };
                    let source = ModuleSource::Oci {
                        reference: pulled.reference,
                        digest: pulled.manifest_digest,
                        config_digest: pulled.config_digest,
                        metadata_digest: pulled.metadata_digest,
                        last_good_digest: None,
                    };
                    match self
                        .commit_staged_module(
                            bus,
                            &pulled.manifest,
                            &pulled.staging_dir,
                            &[],
                            CommitOptions {
                                source,
                                expected_id: None,
                                preserve_last_good: true,
                                inherit_approvals: true,
                                explicit: explicit_mode,
                            },
                        )
                        .await
                    {
                        Ok(item_report) => {
                            let res_idx = report.results.len();
                            committed_deps.push((res_idx, pulled.manifest, tag_hint));
                            report.succeeded += 1;
                            report.results.push(BatchInstallItem {
                                spec,
                                report: Some(item_report),
                                error: None,
                            });
                        }
                        Err(error) => {
                            report.failed += 1;
                            report.results.push(BatchInstallItem {
                                spec,
                                report: None,
                                error: Some(error),
                            });
                        }
                    }
                }
            }
        }

        // Pass 2: resolve transitive dependencies after all batch items are committed.
        for (res_idx, manifest, tag_hint) in &committed_deps {
            if let Some(item_report) = report.results[*res_idx].report.as_mut() {
                self.resolve_and_install_dependencies(
                    bus,
                    manifest,
                    &super::deps::DepSourceContext::Remote {
                        tag_hint: tag_hint.clone(),
                    },
                    &[],
                    &mut item_report.warnings,
                )
                .await;
            }
        }

        if !committed_deps.is_empty() {
            self.prune_orphan_dependencies(bus).await;
            self.reconcile_runtime(bus).await;
            let plan = self.current_dependency_plan();
            for (res_idx, manifest, _) in &committed_deps {
                if let Some(item_report) = report.results[*res_idx].report.as_mut() {
                    item_report.enabled = plan.active_ids.contains(&manifest.id);
                    super::install_helpers::append_plan_warnings(
                        &mut item_report.warnings,
                        plan.warnings.get(&manifest.id),
                    );
                }
            }
        }
        Ok(report)
    }

    /// Upgrade installed modules from subscribed OCI candidate catalogs instead
    /// of scanning each installed module's registry reference individually.
    /// Preserves each module's `explicit` flag and existing permission grants.
    pub async fn candidate_upgrade(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        refresh: bool,
    ) -> Result<BatchInstallReport, String> {
        let snapshot = if refresh {
            self.candidate_refresh(None).await?
        } else {
            self.candidate_snapshot()?
        };
        let enabled_sources: Vec<_> = snapshot.sources.iter().filter(|s| s.enabled).collect();
        if enabled_sources.is_empty() {
            return Err(
                "no enabled OCI candidate catalog subscribed; subscribe to a catalog first".into(),
            );
        }
        if refresh && enabled_sources.iter().all(|s| s.last_error.is_some()) {
            let first_err = enabled_sources
                .first()
                .and_then(|s| s.last_error.as_deref())
                .unwrap_or("catalog refresh failed");
            return Err(format!("failed to refresh candidate catalogs: {first_err}"));
        }
        let specs: Vec<String> = snapshot
            .modules
            .into_iter()
            .filter(|m| m.status == super::candidates::CandidateInstallStatus::UpdateAvailable)
            .map(|m| m.entry.reference)
            .collect();
        if specs.is_empty() {
            return Ok(BatchInstallReport {
                results: Vec::new(),
                succeeded: 0,
                failed: 0,
            });
        }
        self.install_remote_batch_with_mode(bus, &specs, ExplicitMode::Preserve)
            .await
    }

    pub async fn install_path(
        &self,
        bus: &crate::wasm::Bus,
        path: &Path,
        approve: &[String],
    ) -> Result<ModuleReport, String> {
        if super::layout::is_oci_layout_path(path) {
            return self.install_oci_layout(bus, path, approve).await;
        }
        Err(format!(
            "`{}` is not an OCI module package: expected an OCI layout directory or a .oci.tar / .oci.tar.gz file",
            path.display()
        ))
    }

    pub async fn install_oci_layout(
        &self,
        bus: &crate::wasm::Bus,
        path: &Path,
        approve: &[String],
    ) -> Result<ModuleReport, String> {
        let pkg = super::layout::load_oci_layout(path)?;
        let dep_ctx = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(dir) => super::deps::DepSourceContext::LocalDir(dir.to_path_buf()),
            None => super::deps::DepSourceContext::ArchiveOnly,
        };
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        let source = ModuleSource::Oci {
            reference: path.display().to_string(),
            digest: pkg.manifest_digest,
            config_digest: pkg.config_digest,
            metadata_digest: pkg.metadata_digest,
            last_good_digest: None,
        };
        let mut report = self
            .commit_staged_module(
                bus,
                &pkg.manifest,
                &staging,
                approve,
                CommitOptions {
                    source,
                    expected_id: None,
                    preserve_last_good: true,
                    inherit_approvals: true,
                    explicit: ExplicitMode::MarkExplicit,
                },
            )
            .await?;
        self.resolve_and_install_dependencies(
            bus,
            &pkg.manifest,
            &dep_ctx,
            approve,
            &mut report.warnings,
        )
        .await;
        self.prune_orphan_dependencies(bus).await;
        self.reconcile_runtime(bus).await;
        let plan = self.current_dependency_plan();
        report.enabled = plan.active_ids.contains(&pkg.manifest.id);
        super::install_helpers::append_plan_warnings(
            &mut report.warnings,
            plan.warnings.get(&pkg.manifest.id),
        );
        Ok(report)
    }

    pub(super) async fn commit_staged_module(
        &self,
        bus: &crate::wasm::Bus,
        manifest: &ModuleManifest,
        staging: &Path,
        approve: &[String],
        opts: CommitOptions<'_>,
    ) -> Result<ModuleReport, String> {
        let CommitOptions {
            mut source,
            expected_id,
            preserve_last_good,
            inherit_approvals,
            explicit,
        } = opts;
        if let Some(expected) = expected_id
            && manifest.id != expected
        {
            let _ = std::fs::remove_dir_all(staging);
            return Err(format!(
                "package declares id `{}`, expected `{expected}`",
                manifest.id
            ));
        }
        let dirs = ModuleDirs::new(&self.context.paths, &manifest.id);
        let existing = ModuleState::load(&dirs.state())?;
        if preserve_last_good
            && let Some(prev_digest) = existing_oci_digest(existing.as_ref())
            && let ModuleSource::Oci {
                digest: new_digest,
                last_good_digest,
                ..
            } = &mut source
            && prev_digest != *new_digest
        {
            *last_good_digest = Some(prev_digest);
        }
        let permission_grants = grants_for(manifest, existing.as_ref(), approve, inherit_approvals);
        let disabled = existing.as_ref().is_some_and(|s| s.disabled);
        let explicit_flag = match explicit {
            ExplicitMode::MarkExplicit => true,
            ExplicitMode::AsDependency => existing.as_ref().is_some_and(|s| s.explicit),
            ExplicitMode::Preserve => existing.as_ref().is_none_or(|s| s.explicit),
        };

        let mut provisional = ModuleState::new(&manifest.id, &manifest.version);
        provisional.permission_grants = permission_grants.clone();
        provisional.disabled = disabled;

        let mut all_defs = self
            .list_permission_definitions()
            .unwrap_or_else(|_| crate::permissions::builtin_kernel_definitions());
        all_defs.extend(super::module_defined_permissions(manifest));
        let pending = module_pending_permissions(manifest, &provisional, &all_defs);
        let active = module_effectively_enabled(manifest, &provisional, &all_defs);
        let deps_ready_now = {
            let records = self.scan_module_records();
            let refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
                records.iter().map(|(s, m)| (s, m.as_ref())).collect();
            let plan = super::deps::compute_dependency_plan(&refs);
            if manifest.is_meta_package() {
                manifest.packages.iter().filter(|d| !d.optional).all(|dep| {
                    if !plan.active_ids.contains(&dep.package) {
                        return false;
                    }
                    let dep_dirs = ModuleDirs::new(&self.context.paths, &dep.package);
                    self.installed_manifest(&dep_dirs)
                        .is_ok_and(|m| dep.matches_version(&m.version))
                })
            } else {
                let (req_ids, block) = super::deps::resolve_channel_providers(manifest, &refs);
                block.is_none() && req_ids.iter().all(|id| plan.active_ids.contains(id))
            }
        };

        let mut prepared_fp: Option<(Arc<dyn crate::wasm::BusModule>, String)> = None;
        if active && manifest.wasm.is_some() {
            let effective = provisional.permission_grants.clone();
            let fp = match self.module_fingerprint_full(staging, manifest, &effective) {
                Ok(fp) => fp,
                Err(err) => {
                    let _ = std::fs::remove_dir_all(staging);
                    return Err(err);
                }
            };
            if !(self.has_matching_fingerprint(&manifest.id, &fp) && bus.is_mounted(&manifest.id)) {
                match self.prepare_one_module(staging, manifest, &effective) {
                    Ok(Some((prepared, _))) => {
                        prepared_fp = Some((prepared, fp));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let _ = std::fs::remove_dir_all(staging);
                        return Err(err);
                    }
                }
            } else {
                bus.replace_module_grants(&crate::wasm::ModuleKey::new(&manifest.id), effective);
            }
        }

        let staged_vec: Vec<Arc<dyn crate::wasm::BusModule>> = if deps_ready_now {
            prepared_fp
                .as_ref()
                .map(|(m, _)| vec![Arc::clone(m)])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let probe = match self.probe_batch(bus, staged_vec).await {
            Ok(probe) => probe,
            Err(err) => {
                let _ = std::fs::remove_dir_all(staging);
                return Err(err);
            }
        };

        let mut state = self.commit(
            manifest,
            &dirs,
            CommitState {
                existing: existing.as_ref(),
                permission_grants: &permission_grants,
                disabled,
                explicit: explicit_flag,
                source,
            },
        )?;

        if !active || !deps_ready_now || manifest.wasm.is_none() {
            let _ = unmount_module_id(bus, &manifest.id).await;
            self.clear_module_fingerprint(&manifest.id);
        }

        match self.mount_probed_batch(bus, probe).await {
            Ok(()) => {
                if deps_ready_now
                    && let Some((_, fp)) = prepared_fp
                    && bus.is_mounted(&manifest.id)
                {
                    self.record_mounted_fingerprint(&manifest.id, fp);
                }
                state.last_error = None;
                state.save(&dirs.state())?;
                Ok(self.report(manifest, active && deps_ready_now, pending, Vec::new()))
            }
            Err(err) => {
                let _ = unmount_module_id(bus, &manifest.id).await;
                self.clear_module_fingerprint(&manifest.id);
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                Err(err)
            }
        }
    }

    pub(super) async fn probe_batch(
        &self,
        bus: &crate::wasm::Bus,
        modules: Vec<Arc<dyn crate::wasm::BusModule>>,
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        for (probed, module) in modules.iter().enumerate() {
            if let Err(err) = bus.probe(module).await {
                for done in &modules[..probed] {
                    let _ = done.teardown().await;
                }
                return Err(err);
            }
        }
        Ok(modules)
    }

    fn commit(
        &self,
        manifest: &ModuleManifest,
        dirs: &ModuleDirs,
        record: CommitState<'_>,
    ) -> Result<ModuleState, String> {
        let CommitState {
            existing,
            permission_grants,
            disabled,
            explicit,
            source,
        } = record;
        let staging = ModuleDirs::staging_root(&self.context.paths).join(storage_key(&manifest.id));
        if dirs.code().is_dir() {
            let retired = dirs
                .root
                .join(format!(".code-previous-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&retired);
            std::fs::rename(dirs.code(), &retired)
                .map_err(|err| format!("{}: {err}", dirs.code().display()))?;
            if let Err(err) = std::fs::rename(&staging, dirs.code()) {
                let _ = std::fs::rename(&retired, dirs.code());
                return Err(format!("{}: {err}", dirs.code().display()));
            }
            let _ = std::fs::remove_dir_all(&retired);
        } else {
            std::fs::create_dir_all(&dirs.root)
                .map_err(|err| format!("{}: {err}", dirs.root.display()))?;
            std::fs::rename(&staging, dirs.code())
                .map_err(|err| format!("{}: {err}", dirs.code().display()))?;
        }
        let mut state = ModuleState::new(&manifest.id, &manifest.version);
        state.permission_grants = permission_grants.clone();
        state.disabled = disabled;
        state.explicit = explicit;
        state.source = source;
        if let Some(prev) = existing {
            state.installed_at = prev.installed_at.clone();
        }
        state.save(&dirs.state())?;
        Ok(state)
    }

    pub(super) async fn mount_probed_batch(
        &self,
        bus: &crate::wasm::Bus,
        modules: Vec<Arc<dyn crate::wasm::BusModule>>,
    ) -> Result<(), String> {
        for module in modules {
            let id = module.manifest().id;
            if bus.is_mounted(&id) {
                bus.swap_probed(&id, Arc::clone(&module)).await?;
            } else {
                bus.mount_probed(module).await?;
            }
        }
        Ok(())
    }

    pub(super) fn report(
        &self,
        manifest: &ModuleManifest,
        enabled: bool,
        pending: Vec<String>,
        warnings: Vec<String>,
    ) -> ModuleReport {
        ModuleReport {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            installed: true,
            enabled,
            pending,
            warnings,
            last_error: None,
        }
    }
}

enum BatchPlannedSpec {
    Pull {
        spec: String,
        tag_hint: Option<String>,
    },
    Invalid {
        spec: String,
        error: String,
    },
}

enum BatchPulledSlot {
    Pulled {
        spec: String,
        tag_hint: Option<String>,
        cached: Box<super::oci::CachedOciModule>,
    },
    Failed {
        spec: String,
        error: String,
    },
}

fn plan_batch_specs(specs: &[String]) -> Result<Vec<BatchPlannedSpec>, String> {
    if specs.is_empty() {
        return Err("batch install requires at least one OCI reference".into());
    }
    if specs.len() > MAX_BATCH_INSTALL_SPECS {
        return Err(format!(
            "batch install supports at most {MAX_BATCH_INSTALL_SPECS} packages at once"
        ));
    }
    let mut planned = Vec::with_capacity(specs.len());
    let mut seen_ids = std::collections::HashSet::with_capacity(specs.len());
    for raw in specs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !super::oci::is_oci_spec(trimmed) {
            planned.push(BatchPlannedSpec::Invalid {
                spec: trimmed.to_string(),
                error: format!(
                    "`{trimmed}` is not an OCI reference (expected e.g. `ghcr.io/owner/repo`)"
                ),
            });
            continue;
        }
        match super::oci::parse_oci_reference(trimmed) {
            Ok(parsed) => {
                if !seen_ids.insert(parsed.canonical_id()) {
                    continue;
                }
                planned.push(BatchPlannedSpec::Pull {
                    spec: parsed.canonical,
                    tag_hint: parsed.tag,
                });
            }
            Err(err) => {
                planned.push(BatchPlannedSpec::Invalid {
                    spec: trimmed.to_string(),
                    error: err,
                });
            }
        }
    }
    if planned.is_empty() {
        return Err("batch install requires at least one non-empty OCI reference".into());
    }
    Ok(planned)
}

async fn pull_batch_slots(
    paths: crate::host::RidePaths,
    planned: Vec<BatchPlannedSpec>,
) -> Vec<BatchPulledSlot> {
    use futures::stream::{self, StreamExt};

    let mut indexed: Vec<(usize, BatchPulledSlot)> = stream::iter(planned.into_iter().enumerate())
        .map(|(idx, item)| {
            let paths = paths.clone();
            async move {
                let slot = match item {
                    BatchPlannedSpec::Invalid { spec, error } => {
                        BatchPulledSlot::Failed { spec, error }
                    }
                    BatchPlannedSpec::Pull { spec, tag_hint } => {
                        match super::oci::pull_to_cas(&paths, &spec).await {
                            Ok(cached) => BatchPulledSlot::Pulled {
                                spec,
                                tag_hint,
                                cached: Box::new(cached),
                            },
                            Err(error) => BatchPulledSlot::Failed { spec, error },
                        }
                    }
                };
                (idx, slot)
            }
        })
        .buffer_unordered(BATCH_PULL_CONCURRENCY)
        .collect()
        .await;
    indexed.sort_by_key(|(idx, _)| *idx);
    indexed.into_iter().map(|(_, slot)| slot).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{
        PermissionDecision, VIRTUAL_HOST_ENV, VIRTUAL_HOST_FS, builtin_kernel_definitions,
    };
    use crate::wasm::AsyncApiSpec;

    fn virtual_manifest(id: &str, channels: &[&str]) -> ModuleManifest {
        let mut ch_map = serde_json::Map::new();
        let mut op_map = serde_json::Map::new();
        for (i, &addr) in channels.iter().enumerate() {
            let key = format!("c{i}");
            ch_map.insert(key.clone(), serde_json::json!({ "address": addr }));
            op_map.insert(
                format!("o{i}"),
                serde_json::json!({
                    "action": "send",
                    "channel": { "$ref": format!("#/channels/{key}") },
                    "x-mode": "virtual",
                }),
            );
        }
        let spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
            "asyncapi": "3.0.0",
            "info": { "title": id, "version": "0.1.0" },
            "channels": ch_map,
            "operations": op_map,
        }))
        .unwrap();
        ModuleManifest::new(id).with_asyncapi(spec).unwrap()
    }

    #[test]
    fn a_permission_declared_but_not_approved_stays_pending_across_a_restart() {
        let module = virtual_manifest("local/risky-mod", &[VIRTUAL_HOST_FS, VIRTUAL_HOST_ENV]);
        let mut state = ModuleState::new("local/risky-mod", "0.1.0");
        state
            .permission_grants
            .insert(VIRTUAL_HOST_ENV.into(), PermissionDecision::Allow);
        let defs = builtin_kernel_definitions();
        assert_eq!(
            module_pending_permissions(&module, &state, &defs),
            vec![VIRTUAL_HOST_FS.to_string()],
            "the unapproved permission is still pending after a restart"
        );
        state
            .permission_grants
            .insert(VIRTUAL_HOST_FS.into(), PermissionDecision::Allow);
        assert!(module_effectively_enabled(&module, &state, &defs));
    }

    #[test]
    fn unapproved_publish_does_not_inherit_a_previous_approval() {
        let manifest = virtual_manifest("local/risky", &[VIRTUAL_HOST_FS]);
        let mut state = ModuleState::new("local/risky", "0.1.0");
        state
            .permission_grants
            .insert(VIRTUAL_HOST_FS.into(), PermissionDecision::Allow);
        assert_eq!(
            grants_for(&manifest, Some(&state), &[], true).get(VIRTUAL_HOST_FS),
            Some(&PermissionDecision::Allow),
            "a regular upgrade keeps existing approvals"
        );
        assert!(
            grants_for(&manifest, Some(&state), &[], false).is_empty(),
            "an agent publish must re-ask rather than inherit approvals"
        );
    }
}
