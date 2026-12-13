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
use super::{BundleDirs, LoaderContext, pending_permissions, sha256_hex, valid_bundle_name};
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

/// What an install, an enable, or a removal reports back. Serialized as JSON
/// because the shape grows as later phases add sources, build logs, and
/// notices; a WIT record would make each of those a contract change.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct BundleReport {
    pub name: String,
    pub version: String,
    pub installed: bool,
    pub enabled: bool,
    /// The dangerous permissions declared but not yet approved: while this is
    /// non-empty the bundle is on disk and not running.
    pub pending: Vec<DangerousPermission>,
    /// Declared capabilities nothing on the table provides. Warnings only: a
    /// provider may legitimately be installed afterwards.
    pub warnings: Vec<String>,
    /// Runtime error recorded if declarative activation succeeded (`enabled: true`)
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
        manifest: &BundleManifest,
        module: &ModuleManifest,
        approved: &[DangerousPermission],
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
        let perms = manifest.module_permissions(module, approved);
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
    /// (`.oci.tar` / `.oci.tar.gz` bytes), approving `approve`.
    pub async fn install(
        &self,
        bus: &crate::wasm::Bus,
        archive: &[u8],
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        self.install_archive(bus, archive, approve, true).await
    }

    /// Install an archive with no approvals and no inheritance from the
    /// previous version: the agent-publish door. New code that declares
    /// dangerous permissions lands disabled and pending, however the same
    /// name was approved before; a zero-danger bundle still goes live.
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
        approve: &[DangerousPermission],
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
        approve: &[DangerousPermission],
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
                        let pending = pending_permissions(&manifest.permissions, &state.approved);
                        return Ok(self.report(
                            &manifest,
                            state.enabled && pending.is_empty(),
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
                            let pending =
                                pending_permissions(&manifest.permissions, &state.approved);
                            return Ok(self.report(
                                &manifest,
                                state.enabled && pending.is_empty(),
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
        approve: &[DangerousPermission],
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
        approve: &[DangerousPermission],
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
        approve: &[DangerousPermission],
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
        let dirs = BundleDirs::new(&self.context.paths, &manifest.name);
        let existing = BundleState::load(&dirs.state())?;
        if preserve_last_good
            && let (
                Some(BundleState {
                    source:
                        BundleSource::Oci {
                            digest: prev_digest,
                            ..
                        },
                    ..
                }),
                BundleSource::Oci {
                    digest: new_digest,
                    last_good_digest,
                    ..
                },
            ) = (existing.as_ref(), &mut source)
            && prev_digest != new_digest
        {
            *last_good_digest = Some(prev_digest.clone());
        }
        let previous_orders = existing
            .as_ref()
            .map(|state| state.module_orders.clone())
            .unwrap_or_default();
        let approved = approved_for(manifest, existing.as_ref(), approve, inherit_approvals);
        let pending = pending_permissions(&manifest.permissions, &approved);
        if !pending.is_empty() {
            // Disabled on disk must mean disabled at runtime: a previously
            // enabled version's modules come off the table before the new
            // code lands, or they would keep serving under the old approval.
            // Only the old installed manifest may name unmount targets —
            // the incoming manifest is untrusted, and borrowing its module
            // names here would let a new bundle unmount other bundles'
            // running modules by declaring colliding names.
            if existing.as_ref().is_some_and(|state| state.enabled)
                && let Ok(old) = self.installed_manifest(&dirs)
            {
                let mut candidates: Vec<String> = old
                    .modules
                    .iter()
                    .filter(|module| module.target == self.context.target)
                    .map(|module| module.name.clone())
                    .collect();
                candidates.sort();
                candidates.dedup();
                unmount_named_modules(bus, &candidates).await?;
            }
            self.clear_bundle_fingerprints(&manifest.name);
            self.commit(manifest, &dirs, existing.as_ref(), &approved, source)?;
            self.bump_generation();
            return Ok(self.report(manifest, false, pending, Vec::new()));
        }
        let disabled_modules = inherited_disabled_modules(manifest, existing.as_ref());
        let old_kernel_modules: Vec<String> = self
            .installed_manifest(&dirs)
            .ok()
            .map(|old| {
                old.modules
                    .iter()
                    .filter(|m| m.target == self.context.target && m.wasm.is_some())
                    .map(|m| m.name.clone())
                    .collect()
            })
            .unwrap_or_default();

        let active_modules: Vec<&ModuleManifest> = manifest
            .modules
            .iter()
            .filter(|module| {
                module.target == self.context.target
                    && module.wasm.is_some()
                    && !disabled_modules.contains(&module.name)
            })
            .collect();
        let active_names: HashSet<&str> = active_modules.iter().map(|m| m.name.as_str()).collect();
        let to_unmount: Vec<String> = old_kernel_modules
            .into_iter()
            .filter(|name| !active_names.contains(name.as_str()))
            .collect();

        let mut kept: Vec<(String, String)> = Vec::new();
        let mut to_load: Vec<(&ModuleManifest, String)> = Vec::new();
        for module in active_modules {
            let fp = match Self::module_fingerprint(staging, manifest, module, &approved) {
                Ok(fp) => fp,
                Err(err) => {
                    let _ = std::fs::remove_dir_all(staging);
                    return Err(err);
                }
            };
            if self.has_matching_fingerprint(&manifest.name, &module.name, &fp)
                && bus.mounted_order(&module.name).is_some()
            {
                kept.push((module.name.clone(), fp));
            } else {
                to_load.push((module, fp));
            }
        }

        let mut staged = Vec::with_capacity(to_load.len());
        for (module, _) in &to_load {
            match self.prepare_one_module(staging, manifest, module, &approved) {
                Ok(Some(prepared)) => staged.push(prepared),
                Ok(None) => {}
                Err(err) => {
                    let _ = std::fs::remove_dir_all(staging);
                    return Err(err);
                }
            }
        }
        let probe = match self.probe_batch(bus, staged).await {
            Ok(probe) => probe,
            Err(err) => {
                let _ = std::fs::remove_dir_all(staging);
                return Err(err);
            }
        };
        let state = self.commit(manifest, &dirs, existing.as_ref(), &approved, source)?;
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
                let mut state = state;
                state.enabled = true;
                // Disabled and kept unchanged modules carry their onion
                // positions over alongside newly mounted orders.
                let mut merged: BTreeMap<String, usize> = state
                    .module_orders
                    .iter()
                    .filter(|(name, _)| disabled_modules.contains(name))
                    .map(|(name, at)| (name.clone(), *at))
                    .collect();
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
                Ok(self.report(manifest, true, Vec::new(), warnings))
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
                let mut state = state;
                state.enabled = false;
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                Err(err)
            }
        }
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
        approved: &[DangerousPermission],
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
        state.approved = approved.to_vec();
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
        pending: Vec<DangerousPermission>,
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

/// An upgrade keeps what was approved before and asks only about what is new:
/// re-approving the same permission every time trains the user to press yes.
/// A permission the new manifest dropped is forgotten rather than carried.
/// With `inherit` false (agent publish) the slate starts empty: only the
/// permissions approved in this call count, so an empty approval re-asks
/// for every dangerous permission the new code declares.
fn approved_for(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
    approve: &[DangerousPermission],
    inherit: bool,
) -> Vec<DangerousPermission> {
    let mut approved = if inherit {
        existing
            .map(|state| state.approved.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for permission in &manifest.permissions.dangerous {
        if approve.contains(permission) && !approved.contains(permission) {
            approved.push(*permission);
        }
    }
    approved.retain(|permission| manifest.permissions.dangerous.contains(permission));
    approved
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
    use crate::wasm::BundlePermissions;

    #[test]
    fn a_permission_declared_but_not_approved_stays_pending_across_a_restart() {
        // What a boot asks: `enabled` is an intention, availability is the
        // intersection. A hand edit to `enabled: true` therefore cannot grant a
        // capability that was refused before the restart.
        let declared = BundlePermissions {
            dangerous: vec![DangerousPermission::HostFs, DangerousPermission::HostEnv],
        };
        let mut state = BundleState::new("hello-bundle", "0.1.0");
        state.enabled = true;
        state.approved = vec![DangerousPermission::HostEnv];
        assert_eq!(
            pending_permissions(&declared, &state.approved),
            vec![DangerousPermission::HostFs],
            "the unapproved permission is still pending after a restart"
        );
        state.approved = declared.dangerous.clone();
        assert!(pending_permissions(&declared, &state.approved).is_empty());
    }

    #[test]
    fn unapproved_publish_does_not_inherit_a_previous_approval() {
        let mut manifest = BundleManifest::new("hello-bundle", "0.2.0");
        manifest.permissions = BundlePermissions {
            dangerous: vec![DangerousPermission::HostFs],
        };
        let mut state = BundleState::new("hello-bundle", "0.1.0");
        state.approved = vec![DangerousPermission::HostFs];
        assert_eq!(
            approved_for(&manifest, Some(&state), &[], true),
            vec![DangerousPermission::HostFs],
            "a named upgrade keeps the approval it already has"
        );
        assert!(
            approved_for(&manifest, Some(&state), &[], false).is_empty(),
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
