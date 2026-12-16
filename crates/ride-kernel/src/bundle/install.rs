//! Installing, upgrading, enabling, disabling, and removing a code bundle —
//! the sequence of steps, once [`super::layout`] has verified and staged the
//! OCI package and [`super::state`] knows how to write the record.
//!
//! The order of operations is the safety property, so it is written once here
//! and nowhere else:
//!
//! 1. unpack and parse the manifest (nothing has touched the disk yet);
//! 2. check the name — it becomes a directory, and it must match the manifest;
//! 3. unpack into `bundles/.staging/<name>` and check the files the manifest
//!    names are all there;
//! 4. decide `approved`: an upgrade keeps what was approved before, so the
//!    same permission is not re-asked every time, and anything newly declared
//!    is pending;
//! 5. mount from the staging directory *before* committing it, so a bundle
//!    that cannot compile or whose `init` fails leaves no trace;
//! 6. `rename` the staging directory onto `code/`, which is the commit;
//! 7. write `state.json` last: its presence is what a boot means by installed.
//!
//! A bundle whose declared permissions are not all approved is unpacked and
//! recorded but **not mounted** — `enabled` stays false until an approval
//! arrives. That is the only place approval is enforced, and it is why the
//! four capability checks inside `HostState` need no changes: an unmounted
//! module has no `BundleContext` to read permissions from.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::archive;
use super::cas::OciAssetIndex;
pub(super) use super::install_helpers::{
    approved_for, channel_approvals_for, existing_oci_digest, inherited_disabled_modules, names,
    partition_runnable_and_waiting, validate_approval_targets,
};
use super::lifecycle::unmount_named_modules;
use super::pack::slash_path;
use super::state::{BundleSource, BundleState};
use super::{
    BundleDirs, ChannelApprovalMap, LoaderContext, ModuleApprovalMap, bundle_has_active_modules,
    bundle_pending_channel_approvals, bundle_pending_permissions,
    module_approved_channel_approvals, module_approved_permissions, module_effectively_enabled,
    sha256_hex, valid_bundle_name,
};
use crate::wasm::{BundleManifest, ChannelApproval, DangerousPermission, ModuleManifest};

pub(super) struct CommitOptions<'a> {
    pub(super) source: BundleSource,
    pub(super) expected_name: Option<&'a str>,
    pub(super) preserve_last_good: bool,
    /// Whether permissions approved for the previous version carry over.
    /// Agent-driven publishes pass `false`: new code under an old approval
    /// must be re-approved by the user, never silently inherit it.
    pub(super) inherit_approvals: bool,
}

type StagedModulesPartition<'a> = (Vec<(String, String)>, Vec<(&'a ModuleManifest, String)>);

/// What an install, an enable, or a removal reports back. Serialized as JSON
/// because the shape grows as later phases add sources, build logs, and
/// notices; a WIT record would make each of those a contract change.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct BundleReport {
    pub name: String,
    pub version: String,
    pub installed: bool,
    pub enabled: bool,
    /// Dangerous permissions declared per module that are not yet approved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending: ModuleApprovalMap,
    /// Cross-bundle `override` / core `aspect` channel approvals declared per
    /// module that are not yet approved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_channel_approvals: ChannelApprovalMap,
    /// Declared capabilities or multiple-override advisories. Warnings only.
    pub warnings: Vec<String>,
    /// Runtime error recorded if declarative activation succeeded
    /// while mounting/probing failed, keeping declarative and runtime state separate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// The loader a [`crate::wasm::Bus`] carries. It holds what installing needs
/// that the bus does not: the runtime that compiles, the paths that say where
/// a bundle lives, and the target deciding which modules belong on this table.
///
/// One lock serializes every install, removal, and toggle in the process: the
/// disk side (`code/` replaced, `state.json` written) is not safe to interleave,
/// and a daemon is already a single process by `daemon.lock`, so a process-wide
/// mutex is the whole of the exclusion needed.
pub struct ModuleLoader {
    pub(super) context: LoaderContext,
    pub(super) lock: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    pub(super) manifest_cache: Mutex<Option<super::distribute::PeerManifestCache>>,
    pub(super) mounted_fingerprints: Mutex<HashMap<(String, String), String>>,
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
        let wasm_key = slash_path(&wasm_rel);
        let oci_index = OciAssetIndex::load(code);
        let wasm_sha = if let Some(blob_ref) = oci_index
            .as_ref()
            .and_then(|idx| idx.wasm_blobs.get(&wasm_key))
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

    pub(super) fn has_matching_fingerprint(&self, bundle: &str, module: &str, fp: &str) -> bool {
        self.mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(bundle.to_string(), module.to_string()))
            .is_some_and(|cur| cur == fp)
    }

    pub(super) fn record_mounted_fingerprints(&self, bundle: &str, entries: &[(String, String)]) {
        let mut map = self
            .mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (module, fp) in entries {
            map.insert((bundle.to_string(), module.clone()), fp.clone());
        }
    }

    pub(super) fn clear_module_fingerprint(&self, bundle: &str, module: &str) {
        self.mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(bundle.to_string(), module.to_string()));
    }

    pub(super) fn clear_bundle_fingerprints(&self, bundle: &str) {
        self.mounted_fingerprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(b, _), _| b != bundle);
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

    /// Install (or upgrade) the code bundle in an OCI tar archive
    /// (`.oci.tar` / `.oci.tar.gz` bytes), approving `approve` per module.
    pub async fn install(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &ModuleApprovalMap,
    ) -> Result<BundleReport, String> {
        self.install_with_channels(bus, archive, approve, &ChannelApprovalMap::new())
            .await
    }

    pub async fn install_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
    ) -> Result<BundleReport, String> {
        self.install_archive(bus, archive, approve, approve_channels, true)
            .await
    }

    /// Install an archive with no approvals and no inheritance from the
    /// previous version: the agent-publish door. New code that declares
    /// dangerous permissions lands pending per module, however the same
    /// module was approved before; zero-danger modules still go live.
    pub async fn install_unapproved(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
    ) -> Result<BundleReport, String> {
        self.install_archive(
            bus,
            archive,
            &BTreeMap::new(),
            &ChannelApprovalMap::new(),
            false,
        )
        .await
    }

    async fn install_archive(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
        inherit_approvals: bool,
    ) -> Result<BundleReport, String> {
        let pkg = super::layout::load_oci_tar_bytes(archive)?;
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        self.commit_staged_bundle(
            bus,
            &pkg.bundle_manifest,
            &staging,
            approve,
            approve_channels,
            CommitOptions {
                source: BundleSource::Oci {
                    reference: String::new(),
                    digest: pkg.manifest_digest,
                    config_digest: pkg.config_digest,
                    last_good_digest: None,
                },
                expected_name: None,
                preserve_last_good: true,
                inherit_approvals,
            },
        )
        .await
    }

    /// Whether `name` belongs to the platform: an installed bundle whose
    /// manifest declares `essential: true`. This is the gate the agent-publish
    /// door checks on both sides — only an essential bundle may publish, and
    /// none may be overwritten through it.
    pub fn is_essential_bundle(&self, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        let dirs = BundleDirs::new(&self.context.paths, name);
        if BundleState::load(&dirs.state()).ok().flatten().is_none() {
            return false;
        }
        self.installed_manifest(&dirs)
            .is_ok_and(|manifest| manifest.essential)
    }

    /// Inspect a remote OCI bundle manifest & config without pulling layers.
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

    /// Fetch a bundle from an OCI registry and install it.
    pub async fn install_remote(
        &self,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &ModuleApprovalMap,
    ) -> Result<BundleReport, String> {
        self.install_remote_with_channels(bus, spec, approve, &ChannelApprovalMap::new())
            .await
    }

    pub async fn install_remote_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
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
            last_good_digest: None,
        };
        self.commit_staged_bundle(
            bus,
            &pulled.bundle_manifest,
            &pulled.staging_dir,
            approve,
            approve_channels,
            CommitOptions {
                source,
                expected_name: None,
                preserve_last_good: true,
                inherit_approvals: true,
            },
        )
        .await
    }

    /// Re-fetch and upgrade an installed bundle from its recorded remote/OCI source.
    pub async fn upgrade(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        approve: &ModuleApprovalMap,
    ) -> Result<BundleReport, String> {
        self.upgrade_with_channels(bus, name, approve, &ChannelApprovalMap::new())
            .await
    }

    pub async fn upgrade_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
    ) -> Result<BundleReport, String> {
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        let state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("bundle `{name}` is not installed"))?;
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
                        let pending = bundle_pending_permissions(&manifest, &state);
                        let pending_ch = bundle_pending_channel_approvals(&manifest, &state);
                        return Ok(self.report(
                            &manifest,
                            bundle_has_active_modules(&manifest, &state),
                            pending,
                            pending_ch,
                            vec![format!(
                                "pinned to immutable digest {}; install a new tag or digest to change",
                                current_digest
                            )],
                        ));
                    }
                    if approve.is_empty() && approve_channels.is_empty() && healthy {
                        let remote_digest =
                            super::oci::check_remote_digest(&self.context.paths, reference).await?;
                        if remote_digest == *current_digest {
                            let manifest = self.installed_manifest(&dirs)?;
                            let pending = bundle_pending_permissions(&manifest, &state);
                            let pending_ch = bundle_pending_channel_approvals(&manifest, &state);
                            return Ok(self.report(
                                &manifest,
                                bundle_has_active_modules(&manifest, &state),
                                pending,
                                pending_ch,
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
                        last_good_digest: None,
                    };
                    return self
                        .commit_staged_bundle(
                            bus,
                            &pulled.bundle_manifest,
                            &pulled.staging_dir,
                            approve,
                            approve_channels,
                            CommitOptions {
                                source,
                                expected_name: Some(name),
                                preserve_last_good: true,
                                inherit_approvals: true,
                            },
                        )
                        .await;
                }
                if reference.trim().is_empty() {
                    return Err(format!(
                        "bundle `{name}` was installed from a local OCI archive and has no remote source to upgrade from"
                    ));
                }
                let path = std::path::Path::new(reference);
                if super::layout::is_oci_layout_path(path) {
                    return self
                        .install_oci_layout_with_channels(bus, path, approve, approve_channels)
                        .await;
                }
                Err(format!(
                    "bundle `{name}` OCI source `{reference}` is not a valid remote ref or local layout path"
                ))
            }
            BundleSource::Binary => Err(format!(
                "bundle `{name}` was installed from a local OCI archive and has no remote source to upgrade from"
            )),
        }
    }

    /// Install (or upgrade) from a local OCI layout directory or `.oci.tar` /
    /// `.oci.tar.gz` file. Anything else is refused by name.
    pub async fn install_path(
        &self,
        bus: &crate::wasm::Bus,
        path: &std::path::Path,
        approve: &ModuleApprovalMap,
    ) -> Result<BundleReport, String> {
        self.install_path_with_channels(bus, path, approve, &ChannelApprovalMap::new())
            .await
    }

    pub async fn install_path_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        path: &std::path::Path,
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
    ) -> Result<BundleReport, String> {
        if super::layout::is_oci_layout_path(path) {
            return self
                .install_oci_layout_with_channels(bus, path, approve, approve_channels)
                .await;
        }
        Err(format!(
            "`{}` is not an OCI bundle: expected an OCI layout directory or a .oci.tar / .oci.tar.gz file",
            path.display()
        ))
    }

    /// Install (or upgrade) from a local OCI Image Layout directory or `.oci.tar`.
    pub async fn install_oci_layout(
        &self,
        bus: &crate::wasm::Bus,
        path: &std::path::Path,
        approve: &ModuleApprovalMap,
    ) -> Result<BundleReport, String> {
        self.install_oci_layout_with_channels(bus, path, approve, &ChannelApprovalMap::new())
            .await
    }

    pub async fn install_oci_layout_with_channels(
        &self,
        bus: &crate::wasm::Bus,
        path: &std::path::Path,
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
    ) -> Result<BundleReport, String> {
        let pkg = super::layout::load_oci_layout(path)?;
        let _serialized = self.lock.lock().await;
        let staging = super::layout::stage_oci_package(&self.context.paths, &pkg)?;
        let source = BundleSource::Oci {
            reference: path.display().to_string(),
            digest: pkg.manifest_digest,
            config_digest: pkg.config_digest,
            last_good_digest: None,
        };
        self.commit_staged_bundle(
            bus,
            &pkg.bundle_manifest,
            &staging,
            approve,
            approve_channels,
            CommitOptions {
                source,
                expected_name: None,
                preserve_last_good: true,
                inherit_approvals: true,
            },
        )
        .await
    }

    pub(super) async fn commit_staged_bundle(
        &self,
        bus: &crate::wasm::Bus,
        manifest: &BundleManifest,
        staging: &std::path::Path,
        approve: &ModuleApprovalMap,
        approve_channels: &ChannelApprovalMap,
        opts: CommitOptions<'_>,
    ) -> Result<BundleReport, String> {
        let CommitOptions {
            mut source,
            expected_name,
            preserve_last_good,
            inherit_approvals,
        } = opts;
        valid_bundle_name(&manifest.name)?;
        if let Some(expected) = expected_name
            && manifest.name != expected
        {
            let _ = std::fs::remove_dir_all(staging);
            return Err(format!(
                "bundle declares `{}`, expected `{expected}`",
                manifest.name
            ));
        }
        if let Err(err) = validate_approval_targets(manifest, approve)
            .and_then(|()| validate_approval_targets(manifest, approve_channels))
        {
            let _ = std::fs::remove_dir_all(staging);
            return Err(err);
        }
        let dirs = BundleDirs::new(&self.context.paths, &manifest.name);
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
        let module_approvals =
            approved_for(manifest, existing.as_ref(), approve, inherit_approvals);
        let channel_approvals = channel_approvals_for(
            manifest,
            existing.as_ref(),
            approve_channels,
            inherit_approvals,
        );
        let disabled_modules = inherited_disabled_modules(manifest, existing.as_ref());
        let mut provisional = BundleState::new(&manifest.name, &manifest.version);
        provisional.module_approvals = module_approvals.clone();
        provisional.channel_approvals = channel_approvals.clone();
        provisional.disabled_modules = disabled_modules.clone();
        let pending = bundle_pending_permissions(manifest, &provisional);
        let pending_ch = bundle_pending_channel_approvals(manifest, &provisional);
        let bundle_active = bundle_has_active_modules(manifest, &provisional);

        let old_modules = self.old_bundle_modules(&dirs);
        let active_modules: Vec<&ModuleManifest> = manifest
            .modules
            .iter()
            .filter(|module| {
                module.wasm.is_some() && module_effectively_enabled(module, &provisional)
            })
            .collect();
        let active_names: HashSet<&str> = active_modules.iter().map(|m| m.name.as_str()).collect();
        let to_unmount: Vec<String> = old_modules
            .into_iter()
            .filter(|name| !active_names.contains(name.as_str()))
            .collect();

        let (_kept, to_load) = match self.partition_staged_modules(
            bus,
            manifest,
            staging,
            &provisional,
            &active_modules,
        ) {
            Ok(parts) => parts,
            Err(err) => {
                let _ = std::fs::remove_dir_all(staging);
                return Err(err);
            }
        };
        let staged = match self.prepare_staged_batch(staging, manifest, &provisional, &to_load) {
            Ok(staged) => staged,
            Err(err) => {
                let _ = std::fs::remove_dir_all(staging);
                return Err(err);
            }
        };

        // Partition prepared modules into immediately runnable (in DAG order) vs waiting
        // on missing `requires`, and verify no route cycles/conflicts before committing disk.
        let (runnable, waiting) = partition_runnable_and_waiting(bus, &staged);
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
            &module_approvals,
            &channel_approvals,
            source,
        )?;
        if !to_unmount.is_empty() {
            let _ = unmount_named_modules(bus, &manifest.name, &to_unmount).await;
            for name in &to_unmount {
                self.clear_module_fingerprint(&manifest.name, name);
            }
        }
        bus.clear_bundle_waiting(&manifest.name);
        for (key, module, missing) in waiting {
            bus.register_waiting(key, module, missing);
        }
        match self.mount_probed_batch(bus, &manifest.name, probe).await {
            Ok(warnings) => {
                let new_fps: Vec<(String, String)> = to_load
                    .iter()
                    .filter(|(m, _)| bus.is_mounted(&manifest.name, &m.name))
                    .map(|(m, fp)| (m.name.clone(), fp.clone()))
                    .collect();
                self.record_mounted_fingerprints(&manifest.name, &new_fps);
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(manifest, bundle_active, pending, pending_ch, warnings))
            }
            Err(err) => {
                let all_wasm: Vec<String> = manifest
                    .modules
                    .iter()
                    .filter(|m| m.wasm.is_some())
                    .map(|m| m.name.clone())
                    .collect();
                let _ = unmount_named_modules(bus, &manifest.name, &all_wasm).await;
                bus.clear_bundle_waiting(&manifest.name);
                self.clear_bundle_fingerprints(&manifest.name);
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                Err(err)
            }
        }
    }

    fn old_bundle_modules(&self, dirs: &BundleDirs) -> Vec<String> {
        self.installed_manifest(dirs)
            .ok()
            .map(|old| old.modules.iter().map(|m| m.name.clone()).collect())
            .unwrap_or_default()
    }

    fn partition_staged_modules<'a>(
        &self,
        bus: &crate::wasm::Bus,
        manifest: &BundleManifest,
        staging: &Path,
        state: &BundleState,
        active_modules: &[&'a ModuleManifest],
    ) -> Result<StagedModulesPartition<'a>, String> {
        let mut kept = Vec::new();
        let mut to_load = Vec::new();
        for &module in active_modules {
            let approved = module_approved_permissions(module, state);
            let ch_approved = module_approved_channel_approvals(module, state);
            let fp = Self::module_fingerprint_full(staging, module, &approved, &ch_approved)?;
            if self.has_matching_fingerprint(&manifest.name, &module.name, &fp)
                && bus.is_mounted(&manifest.name, &module.name)
            {
                kept.push((module.name.clone(), fp));
            } else {
                to_load.push((module, fp));
            }
        }
        Ok((kept, to_load))
    }

    fn prepare_staged_batch(
        &self,
        staging: &Path,
        manifest: &BundleManifest,
        state: &BundleState,
        to_load: &[(&ModuleManifest, String)],
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        let mut staged = Vec::with_capacity(to_load.len());
        for (module, _) in to_load {
            let approved = module_approved_permissions(module, state);
            if let Some(prepared) = self.prepare_one_module(staging, manifest, module, &approved)? {
                staged.push(prepared);
            }
        }
        Ok(staged)
    }

    /// Health-probe a prepared batch, tearing down the instances that already
    /// started if a later one fails. The caller owns the returned instances and
    /// must either place them or tear them down.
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

    /// Promote the already-staged artifact onto `code/`, then write the record
    /// last. A failed rename rolls the previous code back into place.
    fn commit(
        &self,
        manifest: &BundleManifest,
        dirs: &BundleDirs,
        existing: Option<&BundleState>,
        module_approvals: &ModuleApprovalMap,
        channel_approvals: &ChannelApprovalMap,
        source: BundleSource,
    ) -> Result<BundleState, String> {
        let staging = BundleDirs::staging_root(&self.context.paths).join(&manifest.name);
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
        let mut state = BundleState::new(&manifest.name, &manifest.version);
        state.module_approvals = module_approvals.clone();
        state.channel_approvals = channel_approvals.clone();
        state.source = source;
        state.disabled_modules = inherited_disabled_modules(manifest, existing);
        state.installed_at = existing
            .map(|state| state.installed_at.clone())
            .unwrap_or_else(|| state.installed_at.clone());
        state.save(&dirs.state())?;
        Ok(state)
    }

    /// Mount or hot-swap instances that already passed [`Bus::probe`] without
    /// compiling or initializing them a second time.
    pub(super) async fn mount_probed_batch(
        &self,
        bus: &crate::wasm::Bus,
        bundle: &str,
        modules: Vec<Arc<dyn crate::wasm::BusModule>>,
    ) -> Result<Vec<String>, String> {
        for module in modules {
            let name = module.manifest().name;
            if bus.is_mounted(bundle, &name) {
                bus.swap_probed(bundle, &name, Arc::clone(&module)).await?;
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
        manifest: &BundleManifest,
        enabled: bool,
        pending: ModuleApprovalMap,
        pending_channel_approvals: ChannelApprovalMap,
        warnings: Vec<String>,
    ) -> BundleReport {
        BundleReport {
            name: manifest.name.clone(),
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
        let mut module = ModuleManifest::new("risky-mod");
        module.permissions = BundlePermissions {
            dangerous: vec![DangerousPermission::HostFs, DangerousPermission::HostEnv],
        };
        let mut state = BundleState::new("hello-bundle", "0.1.0");
        state
            .module_approvals
            .insert("risky-mod".into(), vec![DangerousPermission::HostEnv]);
        assert_eq!(
            pending_permissions(
                &module.permissions,
                state
                    .module_approvals
                    .get("risky-mod")
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
            ),
            vec![DangerousPermission::HostFs],
            "the unapproved permission is still pending after a restart"
        );
        state
            .module_approvals
            .insert("risky-mod".into(), module.permissions.dangerous.clone());
        assert!(crate::bundle::module_effectively_enabled(&module, &state));
    }

    #[test]
    fn unapproved_publish_does_not_inherit_a_previous_approval() {
        let mut manifest = BundleManifest::new("hello-bundle", "0.2.0");
        manifest.modules = vec![
            ModuleManifest::new("risky").with_permissions(BundlePermissions {
                dangerous: vec![DangerousPermission::HostFs],
            }),
            ModuleManifest::new("calm"),
        ];
        let mut state = BundleState::new("hello-bundle", "0.1.0");
        state
            .module_approvals
            .insert("risky".into(), vec![DangerousPermission::HostFs]);
        assert_eq!(
            approved_for(&manifest, Some(&state), &BTreeMap::new(), true),
            BTreeMap::from([("risky".into(), vec![DangerousPermission::HostFs])]),
            "a named upgrade keeps the per-module approval it already has"
        );
        assert!(
            approved_for(&manifest, Some(&state), &BTreeMap::new(), false).is_empty(),
            "an agent publish must re-ask: inheriting would run new code \
             under an approval granted to old code"
        );
    }

    #[test]
    fn disabled_modules_survive_an_upgrade_pruned_to_the_new_manifest() {
        let mut manifest = BundleManifest::new("hello-bundle", "0.2.0");
        manifest.modules = vec![
            crate::wasm::ModuleManifest::new("kept"),
            crate::wasm::ModuleManifest::new("brand-new"),
        ];
        let mut state = BundleState::new("hello-bundle", "0.1.0");
        state.disabled_modules = vec![
            "kept".to_string(),
            "dropped".to_string(),
            "kept".to_string(),
        ];
        assert_eq!(
            inherited_disabled_modules(&manifest, Some(&state)),
            vec!["kept".to_string()],
            "still-declared modules stay off, dropped names are forgotten, \
             new modules default on"
        );
        assert!(
            inherited_disabled_modules(&manifest, None).is_empty(),
            "a fresh install disables nothing"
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
