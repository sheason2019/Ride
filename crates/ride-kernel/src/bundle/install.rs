//! Installing, upgrading, enabling, disabling, and removing a code bundle —
//! the sequence of steps, once [`super::archive`] has unpacked the zip and
//! [`super::state`] knows how to write the record.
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

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::archive::{self, Unpacked};
use super::state::{BundleSource, BundleState};
use super::{BundleDirs, LoaderContext, pending_permissions, valid_bundle_name};
use crate::wasm::{BundleManifest, DangerousPermission, Placement};

pub(super) struct CommitOptions<'a> {
    pub(super) source: BundleSource,
    pub(super) expected_name: Option<&'a str>,
    pub(super) preserve_last_good: bool,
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
    pub(super) override_dirs: std::sync::Mutex<Vec<(String, std::path::PathBuf)>>,
    generation: AtomicU64,
    pub(super) manifest_cache: std::sync::Mutex<Option<super::distribute::ClientManifestCache>>,
}

impl ModuleLoader {
    pub fn new(context: LoaderContext) -> Self {
        Self {
            context,
            lock: tokio::sync::Mutex::new(()),
            override_dirs: std::sync::Mutex::new(Vec::new()),
            generation: AtomicU64::new(1),
            manifest_cache: std::sync::Mutex::new(None),
        }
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

    /// Mount development overrides from `dir`. It may be a bundle directory
    /// itself, or a directory *of* bundle directories — a development build
    /// points at all of them at once. Children are mounted in name order, and
    /// the names of every overridden bundle are returned so the disk path can
    /// skip them.
    pub fn mount_override_dir(
        &self,
        orchestrator: &crate::wasm::Orchestrator,
        dir: &std::path::Path,
    ) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        if dir.join(archive::MANIFEST).is_file() {
            names.push(self.mount_one_override(orchestrator, dir)?);
        }
        let mut children: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .map_err(|err| format!("{}: {err}", dir.display()))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.join(archive::MANIFEST).is_file())
            .collect();
        children.sort();
        for child in children {
            names.push(self.mount_one_override(orchestrator, &child)?);
        }
        if names.is_empty() {
            return Err(format!(
                "{}: contains no bundle.json or bundle subdirectories",
                dir.display()
            ));
        }
        self.bump_generation();
        Ok(names)
    }

    /// Mount one bundle that sits in a plain directory (no `state.json`): the
    /// development override. All declared permissions are approved, since this
    /// is a developer pointing the kernel at their own build, not a user
    /// granting a bundle capabilities.
    fn mount_one_override(
        &self,
        orchestrator: &crate::wasm::Orchestrator,
        dir: &std::path::Path,
    ) -> Result<String, String> {
        let raw = std::fs::read_to_string(dir.join(archive::MANIFEST))
            .map_err(|err| format!("{}: {err}", dir.join(archive::MANIFEST).display()))?;
        let manifest = BundleManifest::parse(&raw)?;
        let approved: Vec<DangerousPermission> = manifest.permissions.dangerous.to_vec();
        let mut ordered = Vec::new();
        for module in manifest
            .modules
            .iter()
            .filter(|module| module.target == self.context.target)
        {
            let Some(wasm) = module.wasm.as_deref() else {
                continue;
            };
            let perms = manifest.module_permissions(module, &approved);
            let context =
                self.context
                    .bundle_context(&manifest.name, &module.name, &perms.dangerous);
            let bytes = std::fs::read(dir.join(wasm))
                .map_err(|err| format!("{}: {err}", dir.join(wasm).display()))?;
            ordered.push(Arc::new(self.context.runtime.prepare_module(
                module.clone(),
                context,
                &bytes,
            )?) as Arc<dyn crate::wasm::BusModule>);
        }
        let bus = orchestrator.bus();
        for module in ordered {
            bus.mount_local(crate::wasm::Placement::Fresh, module)?;
        }
        let mut overrides = self.override_dirs.lock().unwrap_or_else(|e| e.into_inner());
        overrides.retain(|(name, _)| name != &manifest.name);
        overrides.push((manifest.name.clone(), dir.to_path_buf()));
        // The bundle name — the one `mount_installed` matches against
        // `state.name` — so the caller can skip this bundle on the disk path.
        Ok(manifest.name)
    }

    /// Install (or upgrade) the code bundle in `zip`, approving `approve`.
    pub async fn install(
        &self,
        bus: &crate::wasm::Bus,
        zip: &[u8],
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        self.install_checked(bus, zip, approve, BundleSource::Binary, None)
            .await
    }

    /// Install (or upgrade) the code bundle in `zip` with an explicit provenance
    /// `source` recorded in `state.json`.
    pub async fn install_with_source(
        &self,
        bus: &crate::wasm::Bus,
        zip: &[u8],
        approve: &[DangerousPermission],
        source: BundleSource,
    ) -> Result<BundleReport, String> {
        self.install_checked(bus, zip, approve, source, None).await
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

    /// Fetch a bundle from an OCI registry, remote URL, or GitHub spec and install it.
    pub async fn install_remote(
        &self,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let catalog = super::catalog::load_catalog(&self.context.paths, None);
        let resolved = super::catalog::resolve_bundle_alias(spec, &catalog);
        if super::oci::is_oci_spec(&resolved) {
            let _serialized = self.lock.lock().await;
            let pulled =
                super::oci::pull_and_stage(&self.context.paths, self.context.target, &resolved)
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
                        expected_name: None,
                        preserve_last_good: true,
                    },
                )
                .await;
        }
        let fetched = super::remote::fetch(&resolved).await?;
        self.install_checked(bus, &fetched.zip, approve, fetched.source, None)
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
                            },
                        )
                        .await;
                }
                let path = std::path::Path::new(reference);
                if super::layout::is_oci_layout_path(path) {
                    return self.install_oci_layout(bus, path, approve).await;
                }
                Err(format!(
                    "bundle `{name}` OCI source `{reference}` is not a valid remote ref or local layout path"
                ))
            }
            BundleSource::Remote {
                spec,
                sha256: current_sha,
                ..
            } => {
                let fetched = super::remote::fetch(spec).await?;
                if let BundleSource::Remote {
                    sha256: fetched_sha,
                    ..
                } = &fetched.source
                    && fetched_sha == current_sha
                    && dirs.code().join(archive::MANIFEST).is_file()
                    && approve.is_empty()
                {
                    let manifest = self.installed_manifest(&dirs)?;
                    let pending = pending_permissions(&manifest.permissions, &state.approved);
                    return Ok(self.report(
                        &manifest,
                        state.enabled && pending.is_empty(),
                        pending,
                        vec!["already up to date".into()],
                    ));
                }
                self.install_checked(bus, &fetched.zip, approve, fetched.source, Some(name))
                    .await
            }
            BundleSource::Binary => Err(format!(
                "bundle `{name}` was installed from a local zip and has no remote source to upgrade from"
            )),
        }
    }

    /// Install (or upgrade) from a local `.oci` directory, `.oci.tar`, or `.zip` path.
    pub async fn install_path(
        &self,
        bus: &crate::wasm::Bus,
        path: &std::path::Path,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        if super::layout::is_oci_layout_path(path) {
            return self.install_oci_layout(bus, path, approve).await;
        }
        let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
        self.install_checked(bus, &bytes, approve, BundleSource::Binary, None)
            .await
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
            },
        )
        .await
    }

    async fn install_checked(
        &self,
        bus: &crate::wasm::Bus,
        zip: &[u8],
        approve: &[DangerousPermission],
        source: BundleSource,
        expected_name: Option<&str>,
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        let unpacked = archive::unpack(zip)?;
        let manifest = BundleManifest::parse(
            std::str::from_utf8(&unpacked.manifest)
                .map_err(|err| format!("bundle.json is not utf-8: {err}"))?,
        )?;
        valid_bundle_name(&manifest.name)?;
        if let Some(expected) = expected_name
            && manifest.name != expected
        {
            return Err(format!(
                "remote archive declares bundle `{}`, expected `{expected}`",
                manifest.name
            ));
        }
        check_artifact(&manifest, &unpacked)?;
        let staging = self.stage(&manifest, &unpacked)?;
        self.commit_staged_bundle(
            bus,
            &manifest,
            &staging,
            approve,
            CommitOptions {
                source,
                expected_name,
                preserve_last_good: true,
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
        let approved = approved_for(manifest, existing.as_ref(), approve);
        let pending = pending_permissions(&manifest.permissions, &approved);
        if !pending.is_empty() {
            self.commit(manifest, &dirs, existing.as_ref(), approve, source)?;
            self.bump_generation();
            return Ok(self.report(manifest, false, pending, Vec::new()));
        }
        let staged = match self.prepare_bundle_from(staging, manifest, &approved) {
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
        let state = self.commit(manifest, &dirs, existing.as_ref(), approve, source)?;
        let mut warnings = Vec::new();
        match self.mount_probed_from(bus, probe, &previous_orders).await {
            Ok((orders, repositioned)) => {
                warnings.extend(repositioned);
                let mut state = state;
                state.enabled = true;
                state.module_orders = orders;
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(manifest, true, Vec::new(), warnings))
            }
            Err(err) => {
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

    /// Write the artifact down and return the record that describes it.
    /// Staging first and renaming once means a failure anywhere above leaves
    /// the previous install exactly as it was.
    fn stage(
        &self,
        manifest: &BundleManifest,
        unpacked: &Unpacked,
    ) -> Result<std::path::PathBuf, String> {
        let staging = BundleDirs::staging_root(&self.context.paths).join(&manifest.name);
        let _ = std::fs::remove_dir_all(&staging);
        for (path, bytes) in &unpacked.files {
            let target = staging.join(archive::safe_relative(path)?);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("{}: {err}", parent.display()))?;
            }
            std::fs::write(&target, bytes).map_err(|err| format!("{}: {err}", target.display()))?;
        }
        std::fs::write(staging.join(archive::MANIFEST), &unpacked.manifest)
            .map_err(|err| format!("{}: {err}", staging.display()))?;
        for module in manifest
            .modules
            .iter()
            .filter(|module| module.target == self.context.target)
        {
            let sandbox = self
                .context
                .paths
                .module_sandbox(&manifest.name, &module.name);
            std::fs::create_dir_all(&sandbox)
                .map_err(|err| format!("{}: {err}", sandbox.display()))?;
        }
        Ok(staging)
    }

    /// Promote the already-staged artifact onto `code/`, then write the record
    /// last. A failed rename rolls the previous code back into place.
    fn commit(
        &self,
        manifest: &BundleManifest,
        dirs: &BundleDirs,
        existing: Option<&BundleState>,
        approve: &[DangerousPermission],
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
        state.approved = approved_for(manifest, existing, approve);
        state.source = source;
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
        }
    }
}

/// Refuse an artifact whose manifest names files it does not carry. A bundle
/// may declare modules for one target only — an optional kernel extension or a
/// client-only helper is installed on both sides and simply mounts nothing
/// where it has no matching module.
fn check_artifact(manifest: &BundleManifest, unpacked: &Unpacked) -> Result<(), String> {
    if manifest.modules.is_empty() {
        return Err(format!(
            "bundle `{}` declares no modules, so there is nothing to mount",
            manifest.name
        ));
    }
    for module in &manifest.modules {
        if let Some(wasm) = module.wasm.as_deref() {
            archive::safe_relative(wasm)?;
            if !unpacked.files.contains_key(wasm) {
                return Err(format!(
                    "bundle `{}` names `{wasm}` for module `{}`, which the zip does not carry",
                    manifest.name, module.name
                ));
            }
        }
        if let Some(ui) = module.ui.as_ref() {
            let entry = ui.normalized_entry();
            let assets = ui.normalized_assets();
            archive::safe_relative(&assets)?;
            archive::safe_relative(&entry)?;
            if !unpacked.files.contains_key(&entry) {
                return Err(format!(
                    "bundle `{}` names ui.entry `{entry}` for module `{}`, which the zip does not carry",
                    manifest.name, module.name
                ));
            }
        }
        if let Some(tui) = module.tui.as_ref() {
            let wasm = tui.normalized_wasm();
            archive::safe_relative(&wasm)?;
            if !unpacked.files.contains_key(&wasm) {
                return Err(format!(
                    "bundle `{}` names tui.wasm `{wasm}` for module `{}`, which the zip does not carry",
                    manifest.name, module.name
                ));
            }
        }
    }
    Ok(())
}

/// An upgrade keeps what was approved before and asks only about what is new:
/// re-approving the same permission every time trains the user to press yes.
/// A permission the new manifest dropped is forgotten rather than carried.
fn approved_for(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
    approve: &[DangerousPermission],
) -> Vec<DangerousPermission> {
    let mut approved = existing
        .map(|state| state.approved.clone())
        .unwrap_or_default();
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
    fn a_single_target_bundle_is_allowed_to_install() {
        // An optional extension may be kernel-only or client-only. Installing
        // it on the other side is fine — it simply mounts nothing there.
        let mut manifest = BundleManifest::new("kernel-only", "0.1.0");
        let mut module = crate::wasm::ModuleManifest::new("only-kernel");
        module.wasm = Some("only.wasm".into());
        manifest.modules.push(module);
        let mut files = std::collections::BTreeMap::new();
        files.insert("only.wasm".to_string(), vec![0, 97, 115, 109]);
        check_artifact(
            &manifest,
            &Unpacked {
                manifest: Vec::new(),
                files,
            },
        )
        .expect("a single-target bundle installs");

        // The one refusal that remains: the manifest names a file the zip lacks.
        let missing = Unpacked {
            manifest: Vec::new(),
            files: std::collections::BTreeMap::new(),
        };
        assert!(
            check_artifact(&manifest, &missing)
                .unwrap_err()
                .contains("which the zip does not carry")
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
