//! Installing and upgrading a single-module OCI package (`1 OCI Package = 1 Module`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::archive;
use super::cas::OciAssetIndex;
use super::identity::storage_key;
pub(super) use super::install_helpers::{
    PrepareJob, PreparedModuleWithFp, existing_oci_digest, grants_for, prepare_jobs_parallel,
    prepare_one_module_with_context,
};
use super::state::{ModuleSource, ModuleState};
use super::{LoaderContext, ModuleDirs, sha256_hex};
use crate::permissions::PermissionGrants;
use crate::wasm::ModuleManifest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExplicitMode {
    MarkExplicit,
    AsDependency,
    Preserve,
}

pub(super) struct StagedBatchEntry {
    pub(super) manifest: ModuleManifest,
    pub(super) staging_dir: std::path::PathBuf,
    pub(super) source: ModuleSource,
    pub(super) expected_id: Option<String>,
    pub(super) explicit: ExplicitMode,
    pub(super) preserve_last_good: bool,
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

    /// Computes a deterministic fingerprint for the mounted WASM instance from
    /// its binary digest, assets digest, and manifest. Permission grants are
    /// enforced dynamically at runtime without restarting the module.
    pub(super) fn module_fingerprint_with_sha(
        module: &ModuleManifest,
        wasm_sha: &str,
        assets_sha: Option<&str>,
    ) -> Result<String, String> {
        let mod_json = serde_json::to_vec(module).map_err(|err| err.to_string())?;
        let combined = serde_json::json!({
            "wasm": wasm_sha,
            "assets": assets_sha,
            "module": String::from_utf8_lossy(&mod_json),
        });
        Ok(sha256_hex(combined.to_string().as_bytes()))
    }

    pub(super) fn module_fingerprint_full(
        &self,
        code: &Path,
        module: &ModuleManifest,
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
        Self::module_fingerprint_with_sha(module, &wasm_sha, assets_sha.as_deref())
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

    async fn finish_single_install(
        &self,
        bus: &crate::wasm::Bus,
        entry: StagedBatchEntry,
        dep_ctx: &super::deps::DepSourceContext,
        approve: &[String],
    ) -> Result<ModuleReport, String> {
        let manifest = entry.manifest.clone();
        let mut precompiled = HashMap::new();
        let mut report = self
            .commit_staged_entry_deferred(bus, entry, approve, true, None, &mut precompiled)
            .await?;
        self.resolve_and_install_dependencies(
            bus,
            std::slice::from_ref(&manifest),
            dep_ctx,
            approve,
            &mut precompiled,
            &mut report.warnings,
        )
        .await;
        self.prune_orphan_dependencies(bus).await;
        self.reconcile_runtime_with_prepared(bus, precompiled).await;
        let plan = self.current_dependency_plan();
        report.enabled = plan.active_ids.contains(&manifest.id);
        super::install_helpers::append_plan_warnings(
            &mut report.warnings,
            plan.warnings.get(&manifest.id),
        );
        Ok(report)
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
        self.finish_single_install(
            bus,
            StagedBatchEntry {
                manifest: pkg.manifest,
                staging_dir: staging,
                source: ModuleSource::Oci {
                    reference: String::new(),
                    digest: pkg.manifest_digest,
                    config_digest: pkg.config_digest,
                    metadata_digest: pkg.metadata_digest,
                    last_good_digest: None,
                },
                expected_id: None,
                explicit: ExplicitMode::MarkExplicit,
                preserve_last_good: true,
            },
            &super::deps::DepSourceContext::ArchiveOnly,
            approve,
        )
        .await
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
        self.finish_single_install(
            bus,
            StagedBatchEntry {
                manifest: pulled.manifest,
                staging_dir: pulled.staging_dir,
                source,
                expected_id: None,
                explicit: ExplicitMode::MarkExplicit,
                preserve_last_good: true,
            },
            &super::deps::DepSourceContext::Remote { tag_hint },
            approve,
        )
        .await
    }

    /// Concurrently pull multiple OCI module packages into CAS outside the loader
    /// lock, then stage, compile in parallel, commit, and resolve dependencies
    /// concurrently under one serialized lock acquisition so intra-batch dependencies
    /// never clobber staging directories or lose their `explicit: true` mark.
    /// Permissions are never auto-approved (`approve = &[]`); modules mount immediately
    /// inside their sandbox and prompt/guide on demand when privileged capabilities are used.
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
        let (mut report, staged_items) =
            self.stage_pulled_batch_slots(ordered, explicit_mode).await;

        // Pass 1b: compile all staged batch packages in parallel before committing.
        let mut compiled_map = self
            .compile_staged_entries_parallel(
                bus,
                &staged_items
                    .iter()
                    .map(|(_, _, entry)| entry)
                    .collect::<Vec<_>>(),
                &[],
                true,
            )
            .await;

        // Pass 1c: commit every compiled batch package to disk.
        let mut precompiled: HashMap<String, PreparedModuleWithFp> = HashMap::new();
        let mut committed_deps: Vec<(usize, ModuleManifest, Option<String>)> = Vec::new();
        for (res_idx, tag_hint, entry) in staged_items {
            let compiled_entry = compiled_map.remove(&entry.manifest.id);
            let manifest = entry.manifest.clone();
            match self
                .commit_staged_entry_deferred(
                    bus,
                    entry,
                    &[],
                    true,
                    compiled_entry,
                    &mut precompiled,
                )
                .await
            {
                Ok(item_report) => {
                    committed_deps.push((res_idx, manifest, tag_hint));
                    report.succeeded += 1;
                    report.results[res_idx].report = Some(item_report);
                }
                Err(error) => {
                    report.failed += 1;
                    report.results[res_idx].error = Some(error);
                }
            }
        }

        // Pass 2: resolve transitive AsyncAPI dependencies concurrently by tag_hint group.
        let mut groups: HashMap<Option<String>, Vec<(usize, ModuleManifest)>> = HashMap::new();
        for (res_idx, manifest, tag_hint) in &committed_deps {
            groups
                .entry(tag_hint.clone())
                .or_default()
                .push((*res_idx, manifest.clone()));
        }
        for (tag_hint, items) in groups {
            let roots: Vec<ModuleManifest> = items.iter().map(|(_, m)| m.clone()).collect();
            let mut group_warnings = Vec::new();
            self.resolve_and_install_dependencies(
                bus,
                &roots,
                &super::deps::DepSourceContext::Remote { tag_hint },
                &[],
                &mut precompiled,
                &mut group_warnings,
            )
            .await;
            if !group_warnings.is_empty()
                && let Some((first_idx, _)) = items.first()
                && let Some(item_report) = report.results[*first_idx].report.as_mut()
            {
                super::install_helpers::append_plan_warnings(
                    &mut item_report.warnings,
                    Some(&group_warnings),
                );
            }
        }

        if !committed_deps.is_empty() {
            self.prune_orphan_dependencies(bus).await;
            self.reconcile_runtime_with_prepared(bus, precompiled).await;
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

    async fn stage_pulled_batch_slots(
        &self,
        ordered: Vec<BatchPulledSlot>,
        explicit_mode: ExplicitMode,
    ) -> (
        BatchInstallReport,
        Vec<(usize, Option<String>, StagedBatchEntry)>,
    ) {
        let mut report = BatchInstallReport {
            results: Vec::with_capacity(ordered.len()),
            succeeded: 0,
            failed: 0,
        };
        let mut staged_items = Vec::new();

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
                    let res_idx = report.results.len();
                    report.results.push(BatchInstallItem {
                        spec,
                        report: None,
                        error: None,
                    });
                    staged_items.push((
                        res_idx,
                        tag_hint,
                        StagedBatchEntry {
                            manifest: pulled.manifest,
                            staging_dir: pulled.staging_dir,
                            source: ModuleSource::Oci {
                                reference: pulled.reference,
                                digest: pulled.manifest_digest,
                                config_digest: pulled.config_digest,
                                metadata_digest: pulled.metadata_digest,
                                last_good_digest: None,
                            },
                            expected_id: None,
                            explicit: explicit_mode,
                            preserve_last_good: true,
                        },
                    ));
                }
            }
        }
        (report, staged_items)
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
        self.finish_single_install(
            bus,
            StagedBatchEntry {
                manifest: pkg.manifest,
                staging_dir: staging,
                source,
                expected_id: None,
                explicit: ExplicitMode::MarkExplicit,
                preserve_last_good: true,
            },
            &dep_ctx,
            approve,
        )
        .await
    }

    pub(super) async fn compile_staged_entries_parallel(
        &self,
        bus: &crate::wasm::Bus,
        entries: &[&StagedBatchEntry],
        approve: &[String],
        inherit_approvals: bool,
    ) -> HashMap<String, Result<Option<PreparedModuleWithFp>, String>> {
        let mut jobs = Vec::new();
        let mut immediate = HashMap::new();
        for entry in entries {
            if let Some(expected) = entry.expected_id.as_deref()
                && entry.manifest.id != expected
            {
                immediate.insert(
                    entry.manifest.id.clone(),
                    Err(format!(
                        "package declares id `{}`, expected `{expected}`",
                        entry.manifest.id
                    )),
                );
                continue;
            }
            let dirs = ModuleDirs::new(&self.context.paths, &entry.manifest.id);
            let existing = match ModuleState::load_for_reinstall(&dirs.state()) {
                Ok(state) => state,
                Err(err) => {
                    immediate.insert(entry.manifest.id.clone(), Err(err));
                    continue;
                }
            };
            let disabled = existing.as_ref().is_some_and(|s| s.disabled);
            if disabled || entry.manifest.wasm.is_none() {
                immediate.insert(entry.manifest.id.clone(), Ok(None));
                continue;
            }
            let grants = grants_for(
                &entry.manifest,
                existing.as_ref(),
                approve,
                inherit_approvals,
            );
            match self.module_fingerprint_full(&entry.staging_dir, &entry.manifest) {
                Ok(fp)
                    if self.has_matching_fingerprint(&entry.manifest.id, &fp)
                        && bus.is_mounted(&entry.manifest.id) =>
                {
                    immediate.insert(entry.manifest.id.clone(), Ok(None));
                }
                Ok(_) => jobs.push(PrepareJob {
                    id: entry.manifest.id.clone(),
                    code_dir: entry.staging_dir.clone(),
                    manifest: entry.manifest.clone(),
                    grants,
                }),
                Err(err) => {
                    immediate.insert(entry.manifest.id.clone(), Err(err));
                }
            }
        }
        if !jobs.is_empty() {
            let job_ids: Vec<String> = jobs.iter().map(|j| j.id.clone()).collect();
            let ctx = self.context.clone();
            match tokio::task::spawn_blocking(move || prepare_jobs_parallel(&ctx, jobs)).await {
                Ok(compiled) => immediate.extend(compiled),
                Err(err) => {
                    let msg = format!("module compile worker failed: {err}");
                    for id in job_ids {
                        immediate.insert(id, Err(msg.clone()));
                    }
                }
            }
        }
        immediate
    }

    pub(super) async fn commit_staged_entry_deferred(
        &self,
        bus: &crate::wasm::Bus,
        entry: StagedBatchEntry,
        approve: &[String],
        inherit_approvals: bool,
        precompiled_result: Option<Result<Option<PreparedModuleWithFp>, String>>,
        precompiled_out: &mut HashMap<String, PreparedModuleWithFp>,
    ) -> Result<ModuleReport, String> {
        let StagedBatchEntry {
            manifest,
            staging_dir,
            mut source,
            expected_id,
            explicit,
            preserve_last_good,
        } = entry;
        if let Some(expected) = expected_id.as_deref()
            && manifest.id != expected
        {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(format!(
                "package declares id `{}`, expected `{expected}`",
                manifest.id
            ));
        }
        let dirs = ModuleDirs::new(&self.context.paths, &manifest.id);
        let existing = match ModuleState::load_for_reinstall(&dirs.state()) {
            Ok(state) => state,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
        };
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
        let permission_grants =
            grants_for(&manifest, existing.as_ref(), approve, inherit_approvals);
        let disabled = existing.as_ref().is_some_and(|s| s.disabled);
        let explicit_flag = match explicit {
            ExplicitMode::MarkExplicit => true,
            ExplicitMode::AsDependency => existing.as_ref().is_some_and(|s| s.explicit),
            ExplicitMode::Preserve => existing.as_ref().is_none_or(|s| s.explicit),
        };

        let compiled = match precompiled_result {
            Some(res) => res,
            None if !disabled && manifest.wasm.is_some() => {
                let fp = match self.module_fingerprint_full(&staging_dir, &manifest) {
                    Ok(fp) => fp,
                    Err(err) => {
                        let _ = std::fs::remove_dir_all(&staging_dir);
                        return Err(err);
                    }
                };
                if self.has_matching_fingerprint(&manifest.id, &fp) && bus.is_mounted(&manifest.id)
                {
                    bus.replace_module_grants(
                        &crate::wasm::ModuleKey::new(&manifest.id),
                        permission_grants.clone(),
                    );
                    Ok(None)
                } else {
                    let ctx = self.context.clone();
                    let code_dir = staging_dir.clone();
                    let mod_clone = manifest.clone();
                    let grants_clone = permission_grants.clone();
                    tokio::task::spawn_blocking(move || {
                        prepare_one_module_with_context(&ctx, &code_dir, &mod_clone, &grants_clone)
                    })
                    .await
                    .map_err(|err| format!("module compile worker failed: {err}"))?
                }
            }
            None => Ok(None),
        };

        let prepared_fp = match compiled {
            Ok(opt) => opt,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
        };

        self.commit(
            &manifest,
            &dirs,
            CommitState {
                existing: existing.as_ref(),
                permission_grants: &permission_grants,
                disabled,
                explicit: explicit_flag,
                source,
            },
        )?;

        if let Some(prepared) = prepared_fp {
            precompiled_out.insert(manifest.id.clone(), prepared);
        }

        Ok(self.report(&manifest, !disabled, Vec::new()))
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

    pub(super) fn report(
        &self,
        manifest: &ModuleManifest,
        enabled: bool,
        warnings: Vec<String>,
    ) -> ModuleReport {
        ModuleReport {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            installed: true,
            enabled,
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
        PermissionDecision, VIRTUAL_HOST_EXEC, VIRTUAL_HOST_FS, builtin_kernel_definitions,
    };
    use crate::wasm::tests::virtual_manifest;

    #[test]
    fn virtual_grants_mount_without_blocking_activation() {
        let module = virtual_manifest("local/risky-mod", &[VIRTUAL_HOST_FS, VIRTUAL_HOST_EXEC]);
        let mut state = ModuleState::new("local/risky-mod", "0.1.0");
        state
            .permission_grants
            .insert(VIRTUAL_HOST_EXEC.into(), PermissionDecision::Allow);
        let defs = builtin_kernel_definitions();
        let views = super::super::module_grant_views(&module, &state, &defs);
        assert_eq!(views.len(), 2);
        let fs_view = views
            .iter()
            .find(|v| v.permission == VIRTUAL_HOST_FS)
            .unwrap();
        let exec_view = views
            .iter()
            .find(|v| v.permission == VIRTUAL_HOST_EXEC)
            .unwrap();
        assert_eq!(fs_view.decision, None);
        assert_eq!(exec_view.decision, Some(PermissionDecision::Allow));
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
