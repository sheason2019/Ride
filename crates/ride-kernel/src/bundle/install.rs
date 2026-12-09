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
use super::{BundleDirs, BundleView, LoaderContext, pending_permissions, valid_bundle_name};
use crate::wasm::{BundleManifest, DangerousPermission, Placement};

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
    context: LoaderContext,
    lock: tokio::sync::Mutex<()>,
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

    /// Fetch a bundle from a remote URL or GitHub spec and install it.
    pub async fn install_remote(
        &self,
        bus: &crate::wasm::Bus,
        spec: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let fetched = super::remote::fetch(spec).await?;
        self.install_checked(bus, &fetched.zip, approve, fetched.source, None)
            .await
    }

    /// Re-fetch and upgrade an installed bundle from its recorded remote source.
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
        let BundleSource::Remote {
            spec,
            sha256: current_sha,
            ..
        } = &state.source
        else {
            return Err(format!(
                "bundle `{name}` was installed from a local zip and has no remote source to upgrade from"
            ));
        };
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
        let dirs = BundleDirs::new(&self.context.paths, &manifest.name);
        check_artifact(&manifest, &unpacked)?;
        let existing = BundleState::load(&dirs.state())?;
        let previous_orders = existing
            .as_ref()
            .map(|state| state.module_orders.clone())
            .unwrap_or_default();
        // Approval is decided before any guest code is compiled or run. A
        // bundle whose dangerous permissions were not approved is installed but
        // must never execute `init` on this host.
        let approved = approved_for(&manifest, existing.as_ref(), approve);
        let pending = pending_permissions(&manifest.permissions, &approved);
        let staging = self.stage(&manifest, &unpacked)?;
        if !pending.is_empty() {
            self.commit(&manifest, &dirs, existing.as_ref(), approve, source)?;
            self.bump_generation();
            return Ok(self.report(&manifest, false, pending, Vec::new()));
        }
        // Compile and health-probe every matching module against the staged
        // artifact. The instances that pass are the ones placed on the table
        // after the commit — no second compile and no second `init`.
        let staged = match self.prepare_bundle_from(&staging, &manifest, &approved) {
            Ok(staged) => staged,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(err);
            }
        };
        let probe = match self.probe_batch(bus, staged).await {
            Ok(probe) => probe,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(err);
            }
        };
        // Every probe passed: only now may the artifact replace the installed
        // code and the probed instances take their places on the table.
        let state = self.commit(&manifest, &dirs, existing.as_ref(), approve, source)?;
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
                Ok(self.report(&manifest, true, Vec::new(), warnings))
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

    /// Turn an installed bundle on or off. Enabling refuses while any declared
    /// permission is unapproved, rather than running it without the host
    /// capabilities it asked for. `approve` names permissions the user has
    /// just consented to: they are merged into the record first, so enabling
    /// an installed-but-pending bundle is one call, not an install again.
    pub async fn set_enabled(
        &self,
        bus: &crate::wasm::Bus,
        name: &str,
        enabled: bool,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        valid_bundle_name(name)?;
        let dirs = BundleDirs::new(&self.context.paths, name);
        let mut state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("bundle `{name}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs)?;
        if !enabled {
            let report = self.report(&manifest, false, Vec::new(), Vec::new());
            // Every WASM module of the bundle serving this target comes off the
            // table: a bundle is its modules, not the one module that happens
            // to share the bundle's name. UI-only modules (`wasm: None`) are
            // never mounted on the WASM bus.
            for module in manifest
                .modules
                .iter()
                .filter(|module| module.target == self.context.target && module.wasm.is_some())
            {
                bus.unmount(&module.name).await?;
            }
            state.enabled = false;
            state.save(&dirs.state())?;
            self.bump_generation();
            return Ok(report);
        }
        // An approval arrives with the enable that asks for it. Only what the
        // manifest declares can be approved: a name the artifact did not ask
        // for grants nothing and is not recorded.
        let mut approved_now = false;
        for permission in approve {
            if manifest.permissions.dangerous.contains(permission)
                && !state.approved.contains(permission)
            {
                state.approved.push(*permission);
                approved_now = true;
            }
        }
        if approved_now {
            state.save(&dirs.state())?;
        }
        let pending = pending_permissions(&manifest.permissions, &state.approved);
        if !pending.is_empty() {
            return Err(format!(
                "bundle `{name}` declares dangerous permissions nobody approved: {}",
                names(&pending).join(", ")
            ));
        }
        let modules = self.prepare_bundle(&dirs, &manifest, &state.approved)?;
        let modules = self.probe_batch(bus, modules).await?;
        let mut warnings = Vec::new();
        let (orders, repositioned) = self
            .mount_probed_from(bus, modules, &state.module_orders)
            .await?;
        warnings.extend(repositioned);
        state.enabled = true;
        state.module_orders = orders;
        state.last_error = None;
        state.save(&dirs.state())?;
        self.bump_generation();
        Ok(self.report(&manifest, true, Vec::new(), warnings))
    }

    /// Unmount a bundle and delete its code and record. Its `data/` survives
    /// unless `purge`, because an uninstall that takes a workspace with it is
    /// not something a user can undo.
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
        // Distinguish "was not mounted" from "could not unmount": a bundle
        // that is installed but disabled has nothing on the table. The
        // mounted check is per declared module: what sits on the table are
        // the bundle's module names, not the bundle's name. A manifest that
        // no longer reads leaves only the one name a single-module install
        // was mounted under.
        let module_names = match self.installed_manifest(&dirs) {
            Ok(manifest) => manifest
                .modules
                .iter()
                .filter(|module| module.target == self.context.target)
                .map(|module| module.name.clone())
                .collect(),
            Err(_) => vec![name.to_string()],
        };
        let mounted = bus.mounted_modules();
        for module in &module_names {
            if mounted
                .iter()
                .any(|mounted_module| mounted_module == module)
            {
                bus.unmount(module).await?;
            }
        }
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

    /// Mount every installed bundle that is switched on and fully approved,
    /// onto `orchestrator`.
    ///
    /// This is the gate a restart goes through, and the reason an approval
    /// holds: `enabled` is only the intention, availability is `enabled` **and**
    /// every declared dangerous permission approved. A hand edit setting
    /// `enabled: true` therefore cannot grant a capability that was refused
    /// before the restart — the gate reads both fields.
    ///
    /// One bundle failing must not stop the daemon. A third-party bundle can be
    /// broken by a half-finished upgrade or a hand edit, and before this gate a
    /// single bad `bundle.json` kept the daemon from starting at all. A failure
    /// is printed, remembered on that bundle, and the rest still mount; the
    /// caller gets one line naming every bundle that did not. The error is
    /// reported rather than swallowed so a boot log says what is wrong.
    ///
    /// Synchronous on purpose: the client orchestrator boots from a lazily
    /// initialised static, and a boot never ran a guest's `init` hook before —
    /// mounting here keeps that shape exactly.
    pub fn mount_installed(
        &self,
        orchestrator: &crate::wasm::Orchestrator,
        skip: &[String],
    ) -> Result<(), String> {
        let bus = orchestrator.bus();
        // One bundle can bring several modules. Collect them all with the
        // position each one recorded, then sort once: mounting bundle by bundle
        // would scramble their relative onion order on every restart.
        let mut pending: Vec<(usize, String, usize, Arc<dyn crate::wasm::BusModule>)> = Vec::new();
        let mut broken = Vec::new();
        for state in self.list()? {
            if skip.contains(&state.name) {
                continue;
            }
            match self.mountable_modules(&state) {
                Ok(modules) => {
                    for (index, module) in modules.into_iter().enumerate() {
                        let name = module.manifest().name;
                        let saved = state.module_orders.get(&name).copied();
                        pending.push((
                            saved.unwrap_or(usize::MAX),
                            state.name.clone(),
                            index,
                            module,
                        ));
                    }
                }
                Err(err) => {
                    eprintln!("bundle `{}` did not mount: {err}", state.name);
                    let mut stopped = state.clone();
                    stopped.last_error = Some(err.clone());
                    let dirs = BundleDirs::new(&self.context.paths, &state.name);
                    let _ = stopped.save(&dirs.state());
                    broken.push(format!("{}: {err}", state.name));
                }
            }
        }
        // Recorded positions first, ascending; modules with no record after,
        // ordered by bundle name and their position in the manifest.
        pending.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for (saved, _bundle, _index, module) in pending {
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
                broken.push(format!("{name}: {err}"));
            }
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

    /// Compile every module of `manifest` that belongs on this target, reading
    /// its wasm out of `dirs.code()`. What the instance may do is `approved`,
    /// never the manifest's declaration: an upgrade that added a permission must
    /// not inherit it just by being started.
    /// Health-probe a prepared batch, tearing down the instances that already
    /// started if a later one fails. The caller owns the returned instances and
    /// must either place them or tear them down.
    async fn probe_batch(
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

    fn prepare_bundle(
        &self,
        dirs: &BundleDirs,
        manifest: &BundleManifest,
        approved: &[DangerousPermission],
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        self.prepare_bundle_from(&dirs.code(), manifest, approved)
    }

    /// The same preparation from an arbitrary code directory, so an artifact
    /// still in staging can be compiled and health-probed before it is allowed
    /// to replace the installed one on disk.
    fn prepare_bundle_from(
        &self,
        code: &std::path::Path,
        manifest: &BundleManifest,
        approved: &[DangerousPermission],
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        let mut prepared = Vec::new();
        for module in manifest
            .modules
            .iter()
            .filter(|module| module.target == self.context.target)
        {
            let Some(wasm) = module.wasm.as_deref() else {
                continue;
            };
            let perms = manifest.module_permissions(module, approved);
            let context =
                self.context
                    .bundle_context(&manifest.name, &module.name, &perms.dangerous);
            let path = code.join(wasm);
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            prepared.push(Arc::new(self.context.runtime.prepare_module(
                module.clone(),
                context,
                &bytes,
            )?) as Arc<dyn crate::wasm::BusModule>);
        }
        Ok(prepared)
    }

    /// The modules of `state` that may mount at boot, with capabilities built
    /// from the record's approvals and never from what the manifest asked for.
    ///
    /// **Why this check has to be here, once per process start**: approval is
    /// not a property of the artifact, it is a decision the user made inside one
    /// running daemon. If a bundle were mounted on the strength of its
    /// `bundle.json` alone, then refusing `host_fs` at install time would hold
    /// only until the next restart — a user who said no would watch the bundle
    /// come back with the whole filesystem after a crash or an upgrade. So the
    /// gate asks again, from the record, every time it boots: `enabled` **and**
    /// every declared permission approved. A hand-edited `enabled: true`
    /// therefore grants nothing. A bundle that is off, or whose permissions are
    /// not all approved, contributes no modules: the record already says so.
    fn mountable_modules(
        &self,
        state: &BundleState,
    ) -> Result<Vec<Arc<dyn crate::wasm::BusModule>>, String> {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        if !dirs.code().join(archive::MANIFEST).is_file() || !state.enabled {
            return Ok(Vec::new());
        }
        let manifest = self.installed_manifest(&dirs)?;
        if !pending_permissions(&manifest.permissions, &state.approved).is_empty() {
            return Ok(Vec::new());
        }
        self.prepare_bundle(&dirs, &manifest, &state.approved)
    }

    /// Every installed bundle, as the daemon would answer "is this running?".
    ///
    /// `enabled` in the record is the user's intention; what a listing has to
    /// report is what is actually running, which is that intention **and** a
    /// full approval set. A record asking to be on while a permission is still
    /// unapproved is corrected here rather than shown as enabled: a client that
    /// read `enabled: true` and found no route would think the daemon was
    /// broken.
    pub fn list(&self) -> Result<Vec<BundleState>, String> {
        let root = BundleDirs::bundles_root(&self.context.paths);
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Ok(Vec::new());
        };
        let mut states = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let dirs = BundleDirs::new(&self.context.paths, &name);
            if let Some(mut state) = BundleState::load(&dirs.state())? {
                if state.enabled {
                    // What is running is the intersection, not the intention.
                    let pending = self
                        .installed_manifest(&dirs)
                        .map(|manifest| pending_permissions(&manifest.permissions, &state.approved))
                        .unwrap_or_default();
                    if !pending.is_empty() {
                        state.enabled = false;
                    }
                }
                states.push(state);
            }
        }
        states.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(states)
    }

    pub(super) fn installed_manifest(&self, dirs: &BundleDirs) -> Result<BundleManifest, String> {
        let path = dirs.code().join(archive::MANIFEST);
        let raw =
            std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        BundleManifest::parse(&raw)
    }

    /// Every installed bundle as a client reads it: the record joined with the
    /// manifest in `code/`. A bundle whose manifest cannot be read is still
    /// listed — the error lands in its `last_error` — because a listing that
    /// dropped a broken bundle would hide exactly the one a user has to fix.
    pub fn list_views(&self) -> Result<Vec<BundleView>, String> {
        let mut views: Vec<BundleView> = self
            .list()?
            .into_iter()
            .map(|state| self.view_of(state))
            .collect();
        views.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(views)
    }

    fn view_of(&self, state: BundleState) -> BundleView {
        let dirs = BundleDirs::new(&self.context.paths, &state.name);
        match self.installed_manifest(&dirs) {
            Ok(manifest) => {
                let pending = pending_permissions(&manifest.permissions, &state.approved);
                BundleView {
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    enabled: state.enabled && pending.is_empty(),
                    declared: manifest.permissions.dangerous.clone(),
                    approved: state.approved.clone(),
                    pending,
                    modules: manifest
                        .modules
                        .iter()
                        .map(|module| module.name.clone())
                        .collect(),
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
                declared: Vec::new(),
                approved: state.approved.clone(),
                pending: Vec::new(),
                modules: Vec::new(),
                essential: false,
                order: state.module_orders.values().copied().min().unwrap_or(0),
                source: state.source.clone(),
                installed_at: state.installed_at.clone(),
                last_error: Some(state.last_error.unwrap_or(err)),
            },
        }
    }

    /// Write the artifact down and return the record that describes it.
    /// Staging first and renaming once means a failure anywhere above leaves
    /// the previous install exactly as it was.
    /// Lay the artifact out in its staging directory. Nothing here touches the
    /// installed `code/` or the running instances: the health probe runs
    /// against this directory before [`Self::commit`] promotes it.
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
    async fn mount_probed_from(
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

    fn report(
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

fn names(permissions: &[DangerousPermission]) -> Vec<String> {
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
