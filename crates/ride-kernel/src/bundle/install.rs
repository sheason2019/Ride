//! Installing and upgrading a single-module OCI package (`1 OCI Package = 1 Module`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::archive;
use super::cas::OciAssetIndex;
use super::identity::storage_key;
pub(super) use super::install_helpers::{
    approved_channels_for, approved_permissions_for, existing_oci_digest, names,
    partition_runnable_and_waiting,
};
use super::lifecycle::unmount_module_id;
use super::state::{BundleSource, BundleState};
use super::{
    BundleDirs, CanonicalId, LoaderContext, module_approved_channel_approvals,
    module_approved_permissions, module_effectively_enabled, module_pending_channel_approvals,
    module_pending_permissions, sha256_hex,
};
use crate::wasm::{ChannelApproval, DangerousPermission, ModuleManifest};

pub(super) struct CommitOptions<'a> {
    pub(super) source: BundleSource,
    pub(super) expected_id: Option<&'a str>,
    pub(super) preserve_last_good: bool,
    /// Whether permissions approved for the previous version carry over.
    /// Agent-driven publishes pass `false`: new code must be re-approved.
    pub(super) inherit_approvals: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct BundleReport {
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<DangerousPermission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_channel_approvals: Vec<ChannelApproval>,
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
}

impl ModuleLoader {
    pub fn new(context: LoaderContext) -> Self {
        Self {
            context,
            lock: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(1),
            manifest_cache: Mutex::new(None),
            mounted_fingerprints: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn module_fingerprint_full(
        code: &Path,
        module: &ModuleManifest,
        module_approved: &[DangerousPermission],
        channel_approved: &[ChannelApproval],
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
        let mut channels: Vec<String> = channel_approved
            .iter()
            .map(ChannelApproval::format_spec)
            .collect();
        channels.sort();
        channels.dedup();
        let combined = serde_json::json!({
            "wasm": wasm_sha,
            "module": String::from_utf8_lossy(&mod_json),
            "perms": perm_names,
            "channels": channels,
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
        self.install_with_channels(bus, archive, approve, &[]).await
    }

    pub async fn install_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
    ) -> Result<BundleReport, String> {
        self.install_archive(bus, archive, approve, approve_channels, true)
            .await
    }

    /// Install an archive with no approvals and no inheritance (agent-publish door).
    pub async fn install_unapproved(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
    ) -> Result<BundleReport, String> {
        self.install_archive(bus, archive, &[], &[], false).await
    }

    async fn install_archive(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
        inherit_approvals: bool,
    ) -> Result<BundleReport, String> {
        let pkg = super::layout::load_oci_tar_bytes(archive)?;
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        self.commit_staged_module(
            bus,
            &pkg.manifest,
            &staging,
            approve,
            approve_channels,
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
            },
        )
        .await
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
        if !super::oci::is_oci_spec(&resolved) {
            return Err(format!(
                "`{spec}` is not an OCI reference (expected e.g. `ghcr.io/owner/repo`)"
            ));
        }
        super::oci::inspect_remote(&self.context.paths, &resolved).await
    }

    pub async fn install_remote(
        &self,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        self.install_remote_with_channels(bus, spec, approve, &[])
            .await
    }

    pub async fn install_remote_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
    ) -> Result<BundleReport, String> {
        let catalog = super::catalog::load_catalog(&self.context.paths, None);
        let resolved = super::catalog::resolve_bundle_alias(spec, &catalog);
        if !super::oci::is_oci_spec(&resolved) {
            return Err(format!(
                "`{spec}` is not an OCI reference (expected e.g. `ghcr.io/owner/repo`)"
            ));
        }
        let _serialized = self.lock.lock().await;
        let pulled = super::oci::pull_and_stage(&self.context.paths, &resolved).await?;
        let source = BundleSource::Oci {
            reference: pulled.reference,
            digest: pulled.manifest_digest,
            config_digest: pulled.config_digest,
            metadata_digest: pulled.metadata_digest,
            last_good_digest: None,
        };
        self.commit_staged_module(
            bus,
            &pulled.manifest,
            &pulled.staging_dir,
            approve,
            approve_channels,
            CommitOptions {
                source,
                expected_id: None,
                preserve_last_good: true,
                inherit_approvals: true,
            },
        )
        .await
    }

    pub async fn upgrade(
        &self,
        bus: &crate::wasm::Bus,
        id: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        self.upgrade_with_channels(bus, id, approve, &[]).await
    }

    pub async fn upgrade_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        id: &str,
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
    ) -> Result<BundleReport, String> {
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = BundleDirs::new(&self.context.paths, id);
        let state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        match &state.source {
            BundleSource::Oci {
                reference,
                digest: current_digest,
                ..
            } => {
                if super::oci::is_oci_spec(reference) {
                    let parsed = super::oci::parse_oci_reference(reference)?;
                    let healthy =
                        dirs.code().join(archive::MANIFEST).is_file() && state.last_error.is_none();
                    if parsed.digest.is_some()
                        && approve.is_empty()
                        && approve_channels.is_empty()
                        && healthy
                    {
                        let manifest = self.installed_manifest(&dirs)?;
                        return Ok(self.report(
                            &manifest,
                            module_effectively_enabled(&manifest, &state),
                            module_pending_permissions(&manifest, &state),
                            module_pending_channel_approvals(&manifest, &state),
                            vec![format!(
                                "pinned to immutable digest {current_digest}; install a new tag or digest to change"
                            )],
                        ));
                    }
                    if approve.is_empty() && approve_channels.is_empty() && healthy {
                        let remote_digest =
                            super::oci::check_remote_digest(&self.context.paths, reference).await?;
                        if remote_digest == *current_digest {
                            let manifest = self.installed_manifest(&dirs)?;
                            return Ok(self.report(
                                &manifest,
                                module_effectively_enabled(&manifest, &state),
                                module_pending_permissions(&manifest, &state),
                                module_pending_channel_approvals(&manifest, &state),
                                vec!["already up to date".into()],
                            ));
                        }
                    }
                    let _serialized = self.lock.lock().await;
                    let pulled = super::oci::pull_and_stage(&self.context.paths, reference).await?;
                    let source = BundleSource::Oci {
                        reference: pulled.reference,
                        digest: pulled.manifest_digest,
                        config_digest: pulled.config_digest,
                        metadata_digest: pulled.metadata_digest,
                        last_good_digest: None,
                    };
                    return self
                        .commit_staged_module(
                            bus,
                            &pulled.manifest,
                            &pulled.staging_dir,
                            approve,
                            approve_channels,
                            CommitOptions {
                                source,
                                expected_id: Some(id),
                                preserve_last_good: true,
                                inherit_approvals: true,
                            },
                        )
                        .await;
                }
                if reference.trim().is_empty() {
                    return Err(format!(
                        "module `{id}` was installed from a local archive and has no remote source to upgrade from"
                    ));
                }
                let path = Path::new(reference);
                if super::layout::is_oci_layout_path(path) {
                    return self
                        .install_oci_layout_with_channels(bus, path, approve, approve_channels)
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
        self.install_path_with_channels(bus, path, approve, &[])
            .await
    }

    pub async fn install_path_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        path: &Path,
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
    ) -> Result<BundleReport, String> {
        if super::layout::is_oci_layout_path(path) {
            return self
                .install_oci_layout_with_channels(bus, path, approve, approve_channels)
                .await;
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
        self.install_oci_layout_with_channels(bus, path, approve, &[])
            .await
    }

    pub async fn install_oci_layout_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        path: &Path,
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
    ) -> Result<BundleReport, String> {
        let pkg = super::layout::load_oci_layout(path)?;
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        let source = BundleSource::Oci {
            reference: path.display().to_string(),
            digest: pkg.manifest_digest,
            config_digest: pkg.config_digest,
            metadata_digest: pkg.metadata_digest,
            last_good_digest: None,
        };
        self.commit_staged_module(
            bus,
            &pkg.manifest,
            &staging,
            approve,
            approve_channels,
            CommitOptions {
                source,
                expected_id: None,
                preserve_last_good: true,
                inherit_approvals: true,
            },
        )
        .await
    }

    pub(super) async fn commit_staged_module(
        &self,
        bus: &crate::wasm::Bus,
        manifest: &ModuleManifest,
        staging: &Path,
        approve: &[DangerousPermission],
        approve_channels: &[ChannelApproval],
        opts: CommitOptions<'_>,
    ) -> Result<BundleReport, String> {
        let CommitOptions {
            mut source,
            expected_id,
            preserve_last_good,
            inherit_approvals,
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
        let approved_channels = approved_channels_for(
            manifest,
            existing.as_ref(),
            approve_channels,
            inherit_approvals,
        );
        let disabled = existing.as_ref().is_some_and(|s| s.disabled);

        let mut provisional = BundleState::new(&manifest.id, &manifest.version);
        provisional.approved_permissions = approved_permissions.clone();
        provisional.approved_channels = approved_channels.clone();
        provisional.disabled = disabled;

        let pending = module_pending_permissions(manifest, &provisional);
        let pending_ch = module_pending_channel_approvals(manifest, &provisional);
        let active = module_effectively_enabled(manifest, &provisional);

        let mut prepared_fp: Option<(Arc<dyn crate::wasm::BusModule>, String)> = None;
        if active && manifest.wasm.is_some() {
            let approved = module_approved_permissions(manifest, &provisional);
            let ch_approved = module_approved_channel_approvals(manifest, &provisional);
            let fp = match Self::module_fingerprint_full(staging, manifest, &approved, &ch_approved)
            {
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
        let (runnable, waiting) = partition_runnable_and_waiting(bus, &staged_vec);
        let probe = match self.probe_batch(bus, runnable).await {
            Ok(probe) => probe,
            Err(err) => {
                let _ = std::fs::remove_dir_all(staging);
                return Err(err);
            }
        };

        let mut state = self.commit(
            manifest,
            &dirs,
            existing.as_ref(),
            &approved_permissions,
            &approved_channels,
            disabled,
            source,
        )?;

        if !active || manifest.wasm.is_none() {
            let _ = unmount_module_id(bus, &manifest.id).await;
            self.clear_module_fingerprint(&manifest.id);
        }
        bus.clear_module_waiting(&manifest.id);
        for (key, module, missing) in waiting {
            bus.register_waiting(key, module, missing);
        }

        match self.mount_probed_batch(bus, probe).await {
            Ok(warnings) => {
                if let Some((_, fp)) = prepared_fp
                    && bus.is_mounted(&manifest.id)
                {
                    self.record_mounted_fingerprint(&manifest.id, fp);
                }
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(manifest, active, pending, pending_ch, warnings))
            }
            Err(err) => {
                let _ = unmount_module_id(bus, &manifest.id).await;
                bus.clear_module_waiting(&manifest.id);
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

    #[allow(
        clippy::too_many_arguments,
        reason = "atomic disk commit pairs manifest, staging dir, state fields, and origin source"
    )]
    fn commit(
        &self,
        manifest: &ModuleManifest,
        dirs: &BundleDirs,
        existing: Option<&BundleState>,
        approved_permissions: &[DangerousPermission],
        approved_channels: &[ChannelApproval],
        disabled: bool,
        source: BundleSource,
    ) -> Result<BundleState, String> {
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
        state.approved_channels = approved_channels.to_vec();
        state.disabled = disabled;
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
    ) -> Result<Vec<String>, String> {
        for module in modules {
            let id = module.manifest().id;
            if bus.is_mounted(&id) {
                bus.swap_probed(&id, Arc::clone(&module)).await?;
            } else {
                bus.mount_probed(module).await?;
            }
        }
        let topology = bus.topology();
        let warnings = topology
            .channels
            .into_iter()
            .flat_map(|ch| ch.warnings)
            .collect();
        Ok(warnings)
    }

    pub(super) fn report(
        &self,
        manifest: &ModuleManifest,
        enabled: bool,
        pending: Vec<DangerousPermission>,
        pending_channel_approvals: Vec<ChannelApproval>,
        warnings: Vec<String>,
    ) -> BundleReport {
        BundleReport {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            installed: true,
            enabled,
            pending,
            pending_channel_approvals,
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
            names(&[DangerousPermission::HostFs, DangerousPermission::HostNet]),
            vec!["host_fs".to_string(), "host_net".to_string()]
        );
    }
}
