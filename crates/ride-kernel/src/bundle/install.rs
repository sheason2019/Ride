//! Installing and upgrading a single-module OCI package (`1 OCI Package = 1 Module`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::archive;
use super::cas::OciAssetIndex;
use super::identity::storage_key;
pub(super) use super::install_helpers::{approved_permissions_for, existing_oci_digest, names};
use super::lifecycle::unmount_module_id;
use super::state::{BundleSource, BundleState};
use super::{
    BundleDirs, CanonicalId, LoaderContext, module_approved_permissions,
    module_effectively_enabled, module_pending_permissions, sha256_hex,
};
use crate::wasm::{DangerousPermission, ModuleManifest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExplicitMode {
    MarkExplicit,
    AsDependency,
    Preserve,
}

pub(super) struct CommitOptions<'a> {
    pub(super) source: BundleSource,
    pub(super) expected_id: Option<&'a str>,
    pub(super) preserve_last_good: bool,
    /// Whether permissions approved for the previous version carry over.
    /// Agent-driven publishes pass `false`: new code must be re-approved.
    pub(super) inherit_approvals: bool,
    pub(super) explicit: ExplicitMode,
}

struct CommitState<'a> {
    existing: Option<&'a BundleState>,
    approved_permissions: &'a [DangerousPermission],
    disabled: bool,
    explicit: bool,
    source: BundleSource,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct BundleReport {
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<DangerousPermission>,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

pub struct ModuleLoader {
    pub(super) context: LoaderContext,
    pub(super) lock: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    pub(super) manifest_cache: Mutex<Option<super::distribute::PeerManifestCache>>,
    pub(super) mounted_fingerprints: Mutex<HashMap<String, String>>,
    pub(super) live_watchers: Mutex<HashMap<String, super::live::LiveWatcherEntry>>,
}

impl Drop for ModuleLoader {
    fn drop(&mut self) {
        self.shutdown_live_watchers();
    }
}

impl ModuleLoader {
    pub fn new(context: LoaderContext) -> Self {
        Self {
            context,
            lock: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(1),
            manifest_cache: Mutex::new(None),
            mounted_fingerprints: Mutex::new(HashMap::new()),
            live_watchers: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn module_fingerprint_full(
        code: &Path,
        module: &ModuleManifest,
        module_approved: &[DangerousPermission],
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
        let mod_json = serde_json::to_vec(module).map_err(|err| err.to_string())?;
        let perms = module.effective_permissions(module_approved);
        let mut perm_names: Vec<&str> = perms
            .dangerous
            .iter()
            .map(|perm| super::permission_name(*perm))
            .collect();
        perm_names.sort_unstable();
        perm_names.dedup();
        let combined = serde_json::json!({
            "wasm": wasm_sha,
            "module": String::from_utf8_lossy(&mod_json),
            "perms": perm_names,
        });
        Ok(sha256_hex(combined.to_string().as_bytes()))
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
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        self.install_archive(bus, archive, approve, true).await
    }

    /// Install an archive with no approvals and no inheritance (agent-publish door).
    pub async fn install_unapproved(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
    ) -> Result<BundleReport, String> {
        self.install_archive(bus, archive, &[], false).await
    }

    async fn install_archive(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &[DangerousPermission],
        inherit_approvals: bool,
    ) -> Result<BundleReport, String> {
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
                    source: BundleSource::Oci {
                        reference: String::new(),
                        digest: pkg.manifest_digest,
                        config_digest: pkg.config_digest,
                        metadata_digest: pkg.metadata_digest,
                        last_good_digest: None,
                    },
                    expected_id: None,
                    preserve_last_good: true,
                    inherit_approvals,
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
        Ok(report)
    }

    pub fn is_essential_module(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let dirs = BundleDirs::new(&self.context.paths, id);
        if BundleState::load(&dirs.state()).ok().flatten().is_none() {
            return false;
        }
        self.installed_manifest(&dirs)
            .is_ok_and(|manifest| manifest.essential)
    }

    pub async fn inspect_remote(&self, spec: &str) -> Result<super::RemoteBundlePreview, String> {
        let catalog = super::catalog::load_catalog(&self.context.paths, None);
        let resolved = super::catalog::resolve_bundle_alias(spec, &catalog);
        if super::live::is_live_url(&resolved) {
            return self.inspect_live(&resolved).await;
        }
        if !super::oci::is_oci_spec(&resolved) {
            return Err(format!(
                "`{spec}` is not an OCI reference or live URL (expected e.g. `ghcr.io/owner/repo` or `http://127.0.0.1:17440`)"
            ));
        }
        super::oci::inspect_remote(&self.context.paths, &resolved).await
    }

    pub async fn install_remote(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let catalog = super::catalog::load_catalog(&self.context.paths, None);
        let resolved = super::catalog::resolve_bundle_alias(spec, &catalog);
        if super::live::is_live_url(&resolved) {
            return self.install_live(bus, &resolved, approve).await;
        }
        if !super::oci::is_oci_spec(&resolved) {
            return Err(format!(
                "`{spec}` is not an OCI reference or live URL (expected e.g. `ghcr.io/owner/repo` or `http://127.0.0.1:17440`)"
            ));
        }
        let tag_hint = super::oci::parse_oci_reference(&resolved)
            .ok()
            .and_then(|p| p.tag);
        let _serialized = self.lock.lock().await;
        let pulled = super::oci::pull_and_stage(&self.context.paths, &resolved).await?;
        let source = BundleSource::Oci {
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
        Ok(report)
    }

    pub async fn upgrade(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        id: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = BundleDirs::new(&self.context.paths, id);
        let state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        match &state.source {
            BundleSource::Live { url, .. } => {
                let report = self
                    .refresh_live_module(bus, id, url, approve, false)
                    .await?;
                if report.enabled {
                    self.ensure_live_watcher(bus, id, url, None);
                } else {
                    self.stop_live_watcher(id);
                }
                Ok(report)
            }
            BundleSource::Oci {
                reference,
                digest: current_digest,
                ..
            } => {
                if super::oci::is_oci_spec(reference) {
                    let parsed = super::oci::parse_oci_reference(reference)?;
                    let healthy =
                        dirs.code().join(archive::MANIFEST).is_file() && state.last_error.is_none();
                    if parsed.digest.is_some() && approve.is_empty() && healthy {
                        let manifest = self.installed_manifest(&dirs)?;
                        return Ok(self.report(
                            &manifest,
                            module_effectively_enabled(&manifest, &state),
                            module_pending_permissions(&manifest, &state),
                            vec![format!(
                                "pinned to immutable digest {current_digest}; install a new tag or digest to change"
                            )],
                        ));
                    }
                    if approve.is_empty() && healthy {
                        let remote_digest =
                            super::oci::check_remote_digest(&self.context.paths, reference).await?;
                        if remote_digest == *current_digest {
                            let manifest = self.installed_manifest(&dirs)?;
                            return Ok(self.report(
                                &manifest,
                                module_effectively_enabled(&manifest, &state),
                                module_pending_permissions(&manifest, &state),
                                vec!["already up to date".into()],
                            ));
                        }
                    }
                    let tag_hint = super::oci::parse_oci_reference(reference)
                        .ok()
                        .and_then(|p| p.tag);
                    let _serialized = self.lock.lock().await;
                    let pulled = super::oci::pull_and_stage(&self.context.paths, reference).await?;
                    let source = BundleSource::Oci {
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
                                expected_id: Some(id),
                                preserve_last_good: true,
                                inherit_approvals: true,
                                explicit: ExplicitMode::Preserve,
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
                    return Ok(report);
                }
                if reference.trim().is_empty() {
                    return Err(format!(
                        "module `{id}` was installed from a local archive and has no remote source to upgrade from"
                    ));
                }
                let path = Path::new(reference);
                if super::layout::is_oci_layout_path(path) {
                    return self
                        .install_oci_layout_with_mode(bus, path, approve, ExplicitMode::Preserve)
                        .await;
                }
                Err(format!(
                    "module `{id}` OCI source `{reference}` is not a valid remote ref or local layout path"
                ))
            }
            BundleSource::Binary => Err(format!(
                "module `{id}` was installed from a local archive and has no remote source to upgrade from"
            )),
        }
    }

    pub async fn install_path(
        &self,
        bus: &crate::wasm::Bus,
        path: &Path,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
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
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        self.install_oci_layout_with_mode(bus, path, approve, ExplicitMode::MarkExplicit)
            .await
    }

    async fn install_oci_layout_with_mode(
        &self,
        bus: &crate::wasm::Bus,
        path: &Path,
        approve: &[DangerousPermission],
        explicit: ExplicitMode,
    ) -> Result<BundleReport, String> {
        let pkg = super::layout::load_oci_layout(path)?;
        let dep_ctx = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(dir) => super::deps::DepSourceContext::LocalDir(dir.to_path_buf()),
            None => super::deps::DepSourceContext::ArchiveOnly,
        };
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        let source = BundleSource::Oci {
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
                    explicit,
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
        Ok(report)
    }

    pub(super) async fn commit_staged_module(
        &self,
        bus: &crate::wasm::Bus,
        manifest: &ModuleManifest,
        staging: &Path,
        approve: &[DangerousPermission],
        opts: CommitOptions<'_>,
    ) -> Result<BundleReport, String> {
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
        let dirs = BundleDirs::new(&self.context.paths, &manifest.id);
        let existing = BundleState::load(&dirs.state()).ok().flatten();
        if preserve_last_good
            && let Some(prev_digest) = existing_oci_digest(existing.as_ref())
            && let BundleSource::Oci {
                digest: new_digest,
                last_good_digest,
                ..
            } = &mut source
            && prev_digest != *new_digest
        {
            *last_good_digest = Some(prev_digest);
        }
        let approved_permissions =
            approved_permissions_for(manifest, existing.as_ref(), approve, inherit_approvals);
        let disabled = existing.as_ref().is_some_and(|s| s.disabled);
        let explicit_flag = match explicit {
            ExplicitMode::MarkExplicit => true,
            ExplicitMode::AsDependency => existing.as_ref().is_some_and(|s| s.explicit),
            ExplicitMode::Preserve => existing.as_ref().is_none_or(|s| s.explicit),
        };

        let mut provisional = BundleState::new(&manifest.id, &manifest.version);
        provisional.approved_permissions = approved_permissions.clone();
        provisional.disabled = disabled;

        let pending = module_pending_permissions(manifest, &provisional);
        let active = module_effectively_enabled(manifest, &provisional);

        let mut prepared_fp: Option<(Arc<dyn crate::wasm::BusModule>, String)> = None;
        if active && manifest.wasm.is_some() {
            let approved = module_approved_permissions(manifest, &provisional);
            let fp = match Self::module_fingerprint_full(staging, manifest, &approved) {
                Ok(fp) => fp,
                Err(err) => {
                    let _ = std::fs::remove_dir_all(staging);
                    return Err(err);
                }
            };
            if !(self.has_matching_fingerprint(&manifest.id, &fp) && bus.is_mounted(&manifest.id)) {
                match self.prepare_one_module(staging, manifest, &approved) {
                    Ok(Some(prepared)) => {
                        prepared_fp = Some((prepared, fp));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let _ = std::fs::remove_dir_all(staging);
                        return Err(err);
                    }
                }
            }
        }

        let staged_vec: Vec<Arc<dyn crate::wasm::BusModule>> = prepared_fp
            .as_ref()
            .map(|(m, _)| vec![Arc::clone(m)])
            .unwrap_or_default();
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
                approved_permissions: &approved_permissions,
                disabled,
                explicit: explicit_flag,
                source,
            },
        )?;

        if !state.source.is_live() {
            self.stop_live_watcher(&manifest.id);
        }

        if !active || manifest.wasm.is_none() {
            let _ = unmount_module_id(bus, &manifest.id).await;
            self.clear_module_fingerprint(&manifest.id);
        }

        match self.mount_probed_batch(bus, probe).await {
            Ok(()) => {
                if let Some((_, fp)) = prepared_fp
                    && bus.is_mounted(&manifest.id)
                {
                    self.record_mounted_fingerprint(&manifest.id, fp);
                }
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(manifest, active, pending, Vec::new()))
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
        dirs: &BundleDirs,
        record: CommitState<'_>,
    ) -> Result<BundleState, String> {
        let CommitState {
            existing,
            approved_permissions,
            disabled,
            explicit,
            source,
        } = record;
        let staging = BundleDirs::staging_root(&self.context.paths).join(storage_key(&manifest.id));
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
        let mut state = BundleState::new(&manifest.id, &manifest.version);
        state.approved_permissions = approved_permissions.to_vec();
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
        pending: Vec<DangerousPermission>,
        warnings: Vec<String>,
    ) -> BundleReport {
        BundleReport {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::pending_permissions;
    use crate::wasm::BundlePermissions;

    #[test]
    fn a_permission_declared_but_not_approved_stays_pending_across_a_restart() {
        let mut module = ModuleManifest::new("local/risky-mod");
        module.permissions = BundlePermissions {
            dangerous: vec![DangerousPermission::HostFs, DangerousPermission::HostEnv],
        };
        let mut state = BundleState::new("local/risky-mod", "0.1.0");
        state.approved_permissions = vec![DangerousPermission::HostEnv];
        assert_eq!(
            pending_permissions(&module.permissions, &state.approved_permissions),
            vec![DangerousPermission::HostFs],
            "the unapproved permission is still pending after a restart"
        );
        state.approved_permissions = module.permissions.dangerous.clone();
        assert!(module_effectively_enabled(&module, &state));
    }

    #[test]
    fn unapproved_publish_does_not_inherit_a_previous_approval() {
        let manifest = ModuleManifest::new("local/risky").with_permissions(BundlePermissions {
            dangerous: vec![DangerousPermission::HostFs],
        });
        let mut state = BundleState::new("local/risky", "0.1.0");
        state.approved_permissions = vec![DangerousPermission::HostFs];
        assert_eq!(
            approved_permissions_for(&manifest, Some(&state), &[], true),
            vec![DangerousPermission::HostFs],
            "a regular upgrade keeps existing approvals"
        );
        assert!(
            approved_permissions_for(&manifest, Some(&state), &[], false).is_empty(),
            "an agent publish must re-ask rather than inherit approvals"
        );
    }

    #[test]
    fn permission_names_are_the_manifest_spelling() {
        assert_eq!(
            names(&[DangerousPermission::HostFs, DangerousPermission::HostExec]),
            vec!["host_fs".to_string(), "host_exec".to_string()]
        );
    }
}
