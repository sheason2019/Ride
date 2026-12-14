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
use super::lifecycle::unmount_named_modules;
use super::pack::slash_path;
use super::state::{BundleSource, BundleState};
use super::{
    BundleDirs, LoaderContext, ModuleApprovalMap, bundle_has_active_modules,
    bundle_pending_permissions, module_approved_permissions, module_effectively_enabled,
    sha256_hex, valid_bundle_name,
};
use crate::wasm::{BundleManifest, DangerousPermission, ModuleManifest, Placement};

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
    /// Pending modules remain on disk and unmounted while zero-permission or
    /// already-approved sibling modules run independently.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending: ModuleApprovalMap,
    /// Declared capabilities nothing on the table provides. Warnings only: a
    /// provider may legitimately be installed afterwards.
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
    pub(super) manifest_cache: Mutex<Option<super::distribute::ClientManifestCache>>,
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

    pub(super) fn module_fingerprint(
        code: &Path,
        module: &ModuleManifest,
        module_approved: &[DangerousPermission],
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
        let combined = serde_json::json!({
            "wasm": wasm_sha,
            "module": String::from_utf8_lossy(&mod_json),
            "perms": perm_names,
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
        self.install_archive(bus, archive, approve, true).await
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
        self.install_archive(bus, archive, &BTreeMap::new(), false)
            .await
    }

    async fn install_archive(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &ModuleApprovalMap,
        inherit_approvals: bool,
    ) -> Result<BundleReport, String> {
        let pkg = super::layout::load_oci_tar_bytes(archive)?;
        let _serialized = self.lock.lock().await;
        let staging =
            super::layout::stage_oci_package(&self.context.paths, self.context.target, &pkg)?;
        self.commit_staged_bundle(
            bus,
            &pkg.bundle_manifest,
            &staging,
            approve,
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
        let catalog = super::catalog::load_catalog(&self.context.paths, None);
        let resolved = super::catalog::resolve_bundle_alias(spec, &catalog);
        if !super::oci::is_oci_spec(&resolved) {
            return Err(format!(
                "`{spec}` is not an OCI reference (expected e.g. `ghcr.io/owner/repo`)"
            ));
        }
        let _serialized = self.lock.lock().await;
        let pulled =
            super::oci::pull_and_stage(&self.context.paths, self.context.target, &resolved).await?;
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
                    if parsed.digest.is_some() && approve.is_empty() && healthy {
                        let manifest = self.installed_manifest(&dirs)?;
                        let pending = bundle_pending_permissions(&manifest, &state);
                        return Ok(self.report(
                            &manifest,
                            bundle_has_active_modules(&manifest, &state),
                            pending,
                            vec![format!(
                                "pinned to immutable digest {}; install a new tag or digest to change",
                                current_digest
                            )],
                        ));
                    }
                    if approve.is_empty() && healthy {
                        let remote_digest =
                            super::oci::check_remote_digest(&self.context.paths, reference).await?;
                        if remote_digest == *current_digest {
                            let manifest = self.installed_manifest(&dirs)?;
                            let pending = bundle_pending_permissions(&manifest, &state);
                            return Ok(self.report(
                                &manifest,
                                bundle_has_active_modules(&manifest, &state),
                                pending,
                                vec!["already up to date".into()],
                            ));
                        }
                    }
                    let _serialized = self.lock.lock().await;
                    let pulled = super::oci::pull_and_stage(
                        &self.context.paths,
                        self.context.target,
                        reference,
                    )
                    .await?;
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
                    return self.install_oci_layout(bus, path, approve).await;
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
        if super::layout::is_oci_layout_path(path) {
            return self.install_oci_layout(bus, path, approve).await;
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
        let pkg = super::layout::load_oci_layout(path)?;
        let _serialized = self.lock.lock().await;
        let staging =
            super::layout::stage_oci_package(&self.context.paths, self.context.target, &pkg)?;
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
        if let Err(err) = validate_approval_targets(manifest, approve) {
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
        let previous_orders = existing
            .as_ref()
            .map(|state| state.module_orders.clone())
            .unwrap_or_default();
        let module_approvals =
            approved_for(manifest, existing.as_ref(), approve, inherit_approvals);
        let disabled_modules = inherited_disabled_modules(manifest, existing.as_ref());
        let mut provisional = BundleState::new(&manifest.name, &manifest.version);
        provisional.module_approvals = module_approvals.clone();
        provisional.disabled_modules = disabled_modules.clone();
        let pending = bundle_pending_permissions(manifest, &provisional);
        let bundle_active = bundle_has_active_modules(manifest, &provisional);

        let old_kernel_modules = self.old_target_kernel_modules(&dirs);
        let active_modules: Vec<&ModuleManifest> = manifest
            .modules
            .iter()
            .filter(|module| {
                module.target == self.context.target
                    && module.wasm.is_some()
                    && module_effectively_enabled(module, &provisional)
            })
            .collect();
        let active_names: HashSet<&str> = active_modules.iter().map(|m| m.name.as_str()).collect();
        let to_unmount: Vec<String> = old_kernel_modules
            .into_iter()
            .filter(|name| !active_names.contains(name.as_str()))
            .collect();

        let (kept, to_load) = match self.partition_staged_modules(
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
        let probe = match self.probe_batch(bus, staged).await {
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
            source,
        )?;
        if !to_unmount.is_empty() {
            let _ = unmount_named_modules(bus, &to_unmount).await;
            for name in &to_unmount {
                self.clear_module_fingerprint(&manifest.name, name);
            }
        }
        let mut warnings = Vec::new();
        match self.mount_probed_from(bus, probe, &previous_orders).await {
            Ok((orders, repositioned)) => {
                warnings.extend(repositioned);
                let new_fps: Vec<(String, String)> = to_load
                    .iter()
                    .map(|(m, fp)| (m.name.clone(), fp.clone()))
                    .collect();
                self.record_mounted_fingerprints(&manifest.name, &new_fps);
                let mut merged = retained_unmounted_orders(&state.module_orders, &active_names);
                for (name, _) in &kept {
                    if let Some(at) = bus.mounted_order(name) {
                        merged.insert(name.clone(), at);
                    }
                }
                merged.extend(orders);
                state.module_orders = merged;
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(manifest, bundle_active, pending, warnings))
            }
            Err(err) => {
                let all_kernel: Vec<String> = manifest
                    .modules
                    .iter()
                    .filter(|m| m.target == self.context.target && m.wasm.is_some())
                    .map(|m| m.name.clone())
                    .collect();
                let _ = unmount_named_modules(bus, &all_kernel).await;
                self.clear_bundle_fingerprints(&manifest.name);
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                Err(err)
            }
        }
    }

    fn old_target_kernel_modules(&self, dirs: &BundleDirs) -> Vec<String> {
        self.installed_manifest(dirs)
            .ok()
            .map(|old| {
                old.modules
                    .iter()
                    .filter(|m| m.target == self.context.target)
                    .map(|m| m.name.clone())
                    .collect()
            })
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
            let fp = Self::module_fingerprint(staging, module, &approved)?;
            if self.has_matching_fingerprint(&manifest.name, &module.name, &fp)
                && bus.mounted_order(&module.name).is_some()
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
        state.source = source;
        // The user's per-module switches are host state, not part of the
        // artifact being replaced: carry them across the upgrade (pruned
        // to the modules the new manifest still declares), with each kept
        // module's saved position, so replacing the code never silently
        // resurrects a module somebody turned off — whoever published the
        // new version, a user install or an agent publish alike.
        state.disabled_modules = inherited_disabled_modules(manifest, existing);
        state.module_orders = existing
            .map(|existing| {
                existing
                    .module_orders
                    .iter()
                    .filter(|(name, _)| manifest.modules.iter().any(|module| &module.name == *name))
                    .map(|(name, at)| (name.clone(), *at))
                    .collect()
            })
            .unwrap_or_default();
        state.installed_at = existing
            .map(|state| state.installed_at.clone())
            .unwrap_or_else(|| state.installed_at.clone());
        state.save(&dirs.state())?;
        Ok(state)
    }

    /// Place the instances that already passed [`Bus::probe`] during a staged
    /// install, without compiling or initializing them a second time.
    pub(super) async fn mount_probed_from(
        &self,
        bus: &crate::wasm::Bus,
        modules: Vec<Arc<dyn crate::wasm::BusModule>>,
        previous_orders: &std::collections::BTreeMap<String, usize>,
    ) -> Result<(std::collections::BTreeMap<String, usize>, Vec<String>), String> {
        let mut orders = std::collections::BTreeMap::new();
        let mut warnings = Vec::new();
        for module in modules {
            let name = module.manifest().name;
            let mounted_at = if bus.mounted_order(&name).is_some() {
                bus.swap_probed(&name, Arc::clone(&module)).await?;
                bus.mounted_order(&name).unwrap_or(0)
            } else if let Some(previous) = previous_orders.get(&name).copied() {
                match bus.mount_probed(Placement::At(previous), Arc::clone(&module)) {
                    Ok(at) => at,
                    Err(err) if err.contains("is held by module") => {
                        warnings.push(format!(
                            "position {previous} was taken, so `{name}` mounts at the end instead: {err}"
                        ));
                        bus.mount_probed(Placement::Fresh, module)?
                    }
                    Err(err) => return Err(err),
                }
            } else {
                bus.mount_probed(Placement::Fresh, module)?
            };
            orders.insert(name, mounted_at);
        }
        Ok((orders, warnings))
    }

    pub(super) fn report(
        &self,
        manifest: &BundleManifest,
        enabled: bool,
        pending: ModuleApprovalMap,
        warnings: Vec<String>,
    ) -> BundleReport {
        BundleReport {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            installed: true,
            enabled,
            pending,
            warnings,
            last_error: None,
        }
    }
}

fn existing_oci_digest(existing: Option<&BundleState>) -> Option<String> {
    match existing.map(|state| &state.source) {
        Some(BundleSource::Oci { digest, .. }) => Some(digest.clone()),
        _ => None,
    }
}

fn retained_unmounted_orders(
    orders: &BTreeMap<String, usize>,
    active_names: &HashSet<&str>,
) -> BTreeMap<String, usize> {
    orders
        .iter()
        .filter(|(name, _)| !active_names.contains(name.as_str()))
        .map(|(name, at)| (name.clone(), *at))
        .collect()
}

pub(super) fn validate_approval_targets(
    manifest: &BundleManifest,
    approve: &ModuleApprovalMap,
) -> Result<(), String> {
    for module_name in approve.keys() {
        if !manifest.modules.iter().any(|m| &m.name == module_name) {
            return Err(format!(
                "bundle `{}` has no module `{module_name}` to approve",
                manifest.name
            ));
        }
    }
    Ok(())
}

/// The previous version's per-module off-switches that still name a module
/// of the new manifest. Modules the new version dropped are forgotten;
/// modules it adds start switched on.
fn inherited_disabled_modules(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
) -> Vec<String> {
    let Some(existing) = existing else {
        return Vec::new();
    };
    let mut disabled: Vec<String> = existing
        .disabled_modules
        .iter()
        .filter(|name| manifest.modules.iter().any(|module| &module.name == *name))
        .cloned()
        .collect();
    disabled.sort();
    disabled.dedup();
    disabled
}

/// An upgrade keeps each module's prior approvals and asks only about what
/// is newly declared for that module. Dropped modules and dropped permissions
/// are pruned automatically. With `inherit` false (agent publish), every
/// module starts empty so new code cannot silently run under old approvals.
fn approved_for(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
    approve: &ModuleApprovalMap,
    inherit: bool,
) -> ModuleApprovalMap {
    let mut out = BTreeMap::new();
    for module in &manifest.modules {
        let mut approved = if inherit {
            existing
                .and_then(|state| state.module_approvals.get(&module.name))
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(extra) = approve.get(&module.name) {
            for permission in extra {
                if module.permissions.dangerous.contains(permission)
                    && !approved.contains(permission)
                {
                    approved.push(*permission);
                }
            }
        }
        approved.retain(|permission| module.permissions.dangerous.contains(permission));
        if !approved.is_empty() {
            out.insert(module.name.clone(), approved);
        }
    }
    out
}

pub(super) fn names(permissions: &[DangerousPermission]) -> Vec<String> {
    permissions
        .iter()
        .map(|permission| {
            serde_json::to_value(permission)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        })
        .collect()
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
