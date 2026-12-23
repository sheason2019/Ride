//! Module package lifecycle management: enable/disable, removal, boot mounting,
//! offline rollback, CAS GC, and flat `BundleView` listings.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::archive;
use super::cas::{BlobCas, OciAssetIndex};
use super::install::{BundleReport, CommitOptions, ExplicitMode, ModuleLoader, names};
use super::layout::stage_from_cas;
use super::oci_contract::{
    MAX_CONFIG_BYTES, OciLayerRole, parse_and_validate_manifest, parse_sha256_digest,
    validate_module_package, validate_wasm_config,
};
use super::state::{BundleSource, BundleState};
use super::{
    BundleDirs, BundleView, CanonicalId, module_approved_permissions, module_effectively_enabled,
    module_pending_permissions, storage_key,
};

type PreparedModuleWithFp = (Arc<dyn crate::wasm::BusModule>, String);
use crate::wasm::{DangerousPermission, ModuleManifest};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

impl ModuleLoader {
    /// Switch an installed module package on or off, optionally granting approvals.
    pub async fn set_enabled(
        self: &Arc<Self>,
        bus: &crate::wasm::Bus,
        id: &str,
        enabled: bool,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = BundleDirs::new(&self.context.paths, id);
        let mut state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        let manifest = self.installed_manifest(&dirs);
        if !enabled {
            return self.disable_module(bus, id, &dirs, state, manifest).await;
        }
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(err) => {
                state.disabled = false;
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                return Ok(BundleReport {
                    id: state.id,
                    version: state.version,
                    installed: true,
                    enabled: true,
                    pending: Vec::new(),
                    warnings: Vec::new(),
                    last_error: Some(err),
                });
            }
        };

        let mut state_changed = grant_permissions(&mut state, &manifest, approve);
        let pending = module_pending_permissions(&manifest, &state);
        if !pending.is_empty() {
            if state_changed {
                state.save(&dirs.state())?;
                self.bump_generation();
            }
            return Err(format!(
                "module `{id}` declares permissions nobody approved (permissions: {})",
                names(&pending).join(", ")
            ));
        }
        if state.disabled {
            state.disabled = false;
            state_changed = true;
        }
        if state_changed {
            state.save(&dirs.state())?;
        }

        let mut prepared_fp = None;
        if manifest.wasm.is_some() && manifest.supports_role(self.context.role) {
            let approved = module_approved_permissions(&manifest, &state);
            let fp = Self::module_fingerprint_full(&dirs.code(), &manifest, &approved)?;
            if !(self.has_matching_fingerprint(id, &fp) && bus.is_mounted(id))
                && let Some((prepared, _)) =
                    self.prepare_one_module(&dirs.code(), &manifest, &approved)?
            {
                prepared_fp = Some((prepared, fp));
            }
        }

        let activation = match prepared_fp {
            Some((prepared, fp)) => match self.probe_batch(bus, vec![prepared]).await {
                Ok(probed) => self
                    .mount_probed_batch(bus, probed)
                    .await
                    .map(|()| Some(fp)),
                Err(err) => Err(err),
            },
            None => Ok(None),
        };

        match activation {
            Ok(fp) => {
                if let Some(fp) = fp
                    && bus.is_mounted(id)
                {
                    self.record_mounted_fingerprint(id, fp);
                }
                state.last_error = None;
                state.save(&dirs.state())?;
                self.bump_generation();
                Ok(self.report(&manifest, true, pending, Vec::new()))
            }
            Err(err) => {
                let _ = unmount_module_id(bus, id).await;
                self.clear_module_fingerprint(id);
                state.last_error = Some(err.clone());
                state.save(&dirs.state())?;
                self.bump_generation();
                let mut report = self.report(&manifest, false, pending, Vec::new());
                report.last_error = Some(err);
                Ok(report)
            }
        }
    }

    async fn disable_module(
        &self,
        bus: &crate::wasm::Bus,
        id: &str,
        dirs: &BundleDirs,
        mut state: BundleState,
        manifest: Result<ModuleManifest, String>,
    ) -> Result<BundleReport, String> {
        unmount_module_id(bus, id).await?;
        self.clear_module_fingerprint(id);
        state.disabled = true;
        state.last_error = None;
        state.save(&dirs.state())?;
        self.bump_generation();
        Ok(match &manifest {
            Ok(manifest) => self.report(
                manifest,
                false,
                module_pending_permissions(manifest, &state),
                Vec::new(),
            ),
            Err(_) => BundleReport {
                id: state.id,
                version: state.version,
                installed: true,
                enabled: false,
                pending: Vec::new(),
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
        let dirs = BundleDirs::new(&self.context.paths, id);
        if !dirs.state().is_file() && !dirs.code().is_dir() {
            return Err(format!("module package `{id}` is not installed"));
        }
        unmount_module_id(bus, id).await?;
        self.clear_module_fingerprint(id);
        let _ = std::fs::remove_dir_all(&dirs.root);
        if purge {
            let _ = std::fs::remove_dir_all(self.context.paths.module_sandbox(id));
            let _ = std::fs::remove_file(self.context.paths.module_storage_file(id));
        }
        self.bump_generation();
        self.prune_orphan_dependencies(bus).await;
        Ok(())
    }

    pub(crate) fn record_module_error(&self, id: &str, error: Option<String>) {
        let dirs = BundleDirs::new(&self.context.paths, id);
        if let Ok(Some(mut state)) = BundleState::load(&dirs.state())
            && state.last_error != error
        {
            state.last_error = error;
            let _ = state.save(&dirs.state());
        }
    }

    pub fn mount_installed(&self, orchestrator: &crate::wasm::Orchestrator) -> Result<(), String> {
        let bus = orchestrator.bus();
        let mut broken = Vec::new();
        let mut states = Vec::new();
        for (id, entry) in self.scan_module_entries() {
            match entry {
                Ok(state) => states.push(state),
                Err(err) => {
                    eprintln!("module `{id}` did not mount: {err}");
                    broken.push(format!("{id}: {err}"));
                }
            }
        }
        let prepared: Vec<(BundleState, Result<Option<PreparedModuleWithFp>, String>)> =
            if states.len() <= 1 {
                states
                    .into_iter()
                    .map(|state| {
                        let res = self.prepare_installed_with_fp(&state);
                        (state, res)
                    })
                    .collect()
            } else {
                std::thread::scope(|scope| {
                    let handles: Vec<_> = states
                        .into_iter()
                        .map(|state| {
                            scope.spawn(move || {
                                let res = self.prepare_installed_with_fp(&state);
                                (state, res)
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join()
                                .unwrap_or_else(|_| panic!("module prepare worker panicked"))
                        })
                        .collect()
                })
            };
        for (state, outcome) in prepared {
            match outcome {
                Ok(Some((module, fp))) => {
                    if let Err(err) = bus.mount_local(module) {
                        self.record_module_error(&state.id, Some(err.clone()));
                        bus.remove_module_local(&state.id);
                        self.clear_module_fingerprint(&state.id);
                        broken.push(format!("{}: {err}", state.id));
                    } else {
                        self.record_mounted_fingerprint(&state.id, fp);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    eprintln!("module `{}` did not mount: {err}", state.id);
                    self.record_module_error(&state.id, Some(err.clone()));
                    broken.push(format!("{}: {err}", state.id));
                }
            }
        }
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

    fn prepare_installed_with_fp(
        &self,
        state: &BundleState,
    ) -> Result<Option<PreparedModuleWithFp>, String> {
        let dirs = BundleDirs::new(&self.context.paths, &state.id);
        if !dirs.code().join(archive::MANIFEST).is_file() {
            return Ok(None);
        }
        let manifest = self.installed_manifest(&dirs)?;
        if manifest.wasm.is_none()
            || !module_effectively_enabled(&manifest, state)
            || !manifest.supports_role(self.context.role)
        {
            return Ok(None);
        }
        let approved = module_approved_permissions(&manifest, state);
        let Some((prepared, wasm_sha)) =
            self.prepare_one_module(&dirs.code(), &manifest, &approved)?
        else {
            return Ok(None);
        };
        let fp = Self::module_fingerprint_with_sha(&manifest, &approved, &wasm_sha)?;
        Ok(Some((prepared, fp)))
    }

    pub(super) fn prepare_one_module(
        &self,
        code: &std::path::Path,
        module: &ModuleManifest,
        module_approved: &[DangerousPermission],
    ) -> Result<Option<PreparedModuleWithFp>, String> {
        let Some(wasm) = module.wasm.as_deref() else {
            return Ok(None);
        };
        let oci_index = OciAssetIndex::load(code);
        let assets_dir =
            if let Some(blob) = oci_index.as_ref().and_then(|idx| idx.assets_layer.as_ref()) {
                let root = self.context.paths.root().join("blobs").join("assets");
                if let Some(dir) = super::cache::assets_cache_dir(&root, &blob.sha256)
                    && super::cache::has_cached_assets(&root, &blob.sha256)
                {
                    Some(dir)
                } else if let Some(bytes) =
                    BlobCas::new(self.context.paths.blob_cache()).read_verified(&blob.sha256)?
                {
                    Some(super::cache::write_cached_assets(
                        &root,
                        &blob.sha256,
                        &bytes,
                    )?)
                } else {
                    module
                        .normalized_assets()
                        .map(|rel| code.join(rel))
                        .filter(|dir| dir.is_dir())
                }
            } else {
                module
                    .normalized_assets()
                    .map(|rel| code.join(rel))
                    .filter(|dir| dir.is_dir())
            };
        let perms = module.effective_permissions(module_approved);
        let context = self
            .context
            .bundle_context(&module.id, assets_dir, &perms.dangerous);
        let path = code.join(wasm);
        let (prepared, wasm_sha) = if let Some(blob) =
            oci_index.as_ref().and_then(|idx| idx.wasm_blob.as_ref())
        {
            let prepared = self.context.runtime.prepare_module_cached(
                module.clone(),
                context,
                &blob.sha256,
                || std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display())),
            )?;
            (prepared, blob.sha256.clone())
        } else {
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            let wasm_sha = super::sha256_hex(&bytes);
            let prepared = self.context.runtime.prepare_module_cached(
                module.clone(),
                context,
                &wasm_sha,
                || Ok(bytes),
            )?;
            (prepared, wasm_sha)
        };
        Ok(Some((
            Arc::new(prepared) as Arc<dyn crate::wasm::BusModule>,
            wasm_sha,
        )))
    }

    fn scan_module_entries(&self) -> Vec<(String, Result<BundleState, String>)> {
        let root = BundleDirs::modules_root(&self.context.paths);
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if dir_name.starts_with('.') {
                continue;
            }
            let dirs = BundleDirs::from_dir_name(&self.context.paths, &dir_name);
            match BundleState::load(&dirs.state()) {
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

    pub fn list(&self) -> Result<Vec<BundleState>, String> {
        Ok(self
            .scan_module_entries()
            .into_iter()
            .filter_map(|(_, res)| res.ok())
            .collect())
    }

    pub(super) fn installed_manifest(&self, dirs: &BundleDirs) -> Result<ModuleManifest, String> {
        let path = dirs.code().join(archive::MANIFEST);
        let raw =
            std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        ModuleManifest::parse(&raw)
    }

    pub fn list_views(&self) -> Result<Vec<BundleView>, String> {
        Ok(self
            .scan_module_entries()
            .into_iter()
            .map(|(id, res)| match res {
                Ok(state) => self.view_of(state),
                Err(err) => self.broken_state_view(&id, err),
            })
            .collect())
    }

    fn broken_state_view(&self, id: &str, err: String) -> BundleView {
        let dirs = BundleDirs::new(&self.context.paths, id);
        let version = read_json_string_field(&dirs.state(), "version")
            .or_else(|| read_json_string_field(&dirs.code().join(archive::MANIFEST), "version"))
            .unwrap_or_default();
        BundleView {
            id: id.to_string(),
            storage_key: storage_key(id),
            version,
            enabled: false,
            disabled: false,
            explicit: true,
            is_meta: false,
            provides: Vec::new(),
            dependencies: Vec::new(),
            declared_permissions: Vec::new(),
            approved_permissions: Vec::new(),
            pending_permissions: Vec::new(),
            has_wasm: false,
            has_assets: false,
            essential: false,
            order: 0,
            source: BundleSource::default(),
            installed_at: String::new(),
            last_error: Some(err),
        }
    }

    fn view_of(&self, state: BundleState) -> BundleView {
        let dirs = BundleDirs::new(&self.context.paths, &state.id);
        match self.installed_manifest(&dirs) {
            Ok(manifest) => BundleView {
                id: manifest.id.clone(),
                storage_key: storage_key(&manifest.id),
                version: manifest.version.clone(),
                enabled: module_effectively_enabled(&manifest, &state),
                disabled: state.disabled,
                explicit: state.explicit,
                is_meta: manifest.is_meta_package(),
                provides: manifest.provides.clone(),
                dependencies: manifest.dependencies.clone(),
                declared_permissions: manifest.permissions.dangerous.clone(),
                approved_permissions: module_approved_permissions(&manifest, &state),
                pending_permissions: module_pending_permissions(&manifest, &state),
                has_wasm: manifest.wasm.is_some(),
                has_assets: manifest.assets.is_some(),
                essential: manifest.essential,
                order: 0,
                source: state.source.clone(),
                installed_at: state.installed_at.clone(),
                last_error: state.last_error.clone(),
            },
            Err(err) => BundleView {
                id: state.id.clone(),
                storage_key: storage_key(&state.id),
                version: state.version.clone(),
                enabled: false,
                disabled: state.disabled,
                explicit: state.explicit,
                is_meta: false,
                provides: Vec::new(),
                dependencies: Vec::new(),
                declared_permissions: Vec::new(),
                approved_permissions: state.approved_permissions.clone(),
                pending_permissions: Vec::new(),
                has_wasm: false,
                has_assets: false,
                essential: false,
                order: 0,
                source: state.source.clone(),
                installed_at: state.installed_at.clone(),
                last_error: Some(state.last_error.unwrap_or(err)),
            },
        }
    }

    /// Roll back an OCI-installed module offline using its recorded `last_good_digest`
    /// and local host CAS blobs (zero network calls).
    pub async fn rollback(&self, bus: &crate::wasm::Bus, id: &str) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        let canonical = CanonicalId::parse(id)?;
        let id = canonical.as_str();
        let dirs = BundleDirs::new(&self.context.paths, id);
        let state = BundleState::load(&dirs.state())?
            .ok_or_else(|| format!("module package `{id}` is not installed"))?;
        let (reference, prev_digest) = match &state.source {
            BundleSource::Oci {
                reference,
                last_good_digest: Some(prev),
                ..
            } => (reference.clone(), prev.clone()),
            BundleSource::Oci { .. } => {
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
        let wasm_config = validate_wasm_config(&validated, &config_bytes)?;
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
        let manifest =
            validate_module_package(&validated, &wasm_config, metadata_bytes.as_deref())?;
        let staging = stage_from_cas(&self.context.paths, &cas, &validated, &manifest)?;
        let source = BundleSource::Oci {
            reference,
            digest: prev_digest,
            config_digest: format!("sha256:{}", validated.config_digest),
            metadata_digest,
            last_good_digest: None,
        };
        let report = self
            .commit_staged_module(
                bus,
                &manifest,
                &staging,
                &[],
                CommitOptions {
                    source,
                    expected_id: Some(id),
                    preserve_last_good: false,
                    inherit_approvals: true,
                    explicit: ExplicitMode::Preserve,
                },
            )
            .await?;
        self.prune_orphan_dependencies(bus).await;
        Ok(report)
    }

    pub async fn gc_blobs(&self) -> Result<GcReport, String> {
        let _serialized = self.lock.lock().await;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let mut kept = HashSet::new();
        for state in self.list()? {
            let dirs = BundleDirs::new(&self.context.paths, &state.id);
            if let Some(assets) = OciAssetIndex::load(&dirs.code()) {
                if let Some(blob) = assets.wasm_blob {
                    kept.insert(blob.sha256);
                }
                if let Some(blob) = assets.assets_layer {
                    kept.insert(blob.sha256);
                }
            }
            if let BundleSource::Oci {
                digest,
                config_digest,
                metadata_digest,
                last_good_digest,
                ..
            } = &state.source
            {
                mark_oci_tree(&cas, digest, &mut kept);
                if let Ok(cfg_hex) = parse_sha256_digest(config_digest) {
                    kept.insert(cfg_hex);
                }
                if !metadata_digest.is_empty()
                    && let Ok(meta_hex) = parse_sha256_digest(metadata_digest)
                {
                    kept.insert(meta_hex);
                }
                if let Some(prev) = last_good_digest {
                    mark_oci_tree(&cas, prev, &mut kept);
                }
            }
        }

        let mut report = GcReport::default();
        for (hex, size) in cas.list_digests()? {
            if kept.contains(&hex) {
                report.kept_blobs += 1;
            } else if cas.remove(&hex)? {
                report.removed_blobs += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(size);
            }
        }
        Ok(report)
    }
}

pub(super) async fn unmount_module_id(bus: &crate::wasm::Bus, id: &str) -> Result<(), String> {
    if bus.is_mounted(id) {
        bus.unmount(id).await?;
    }
    Ok(())
}

fn grant_permissions(
    state: &mut BundleState,
    module: &ModuleManifest,
    perms: &[DangerousPermission],
) -> bool {
    let mut changed = false;
    for permission in perms {
        if module.permissions.dangerous.contains(permission)
            && !state.approved_permissions.contains(permission)
        {
            state.approved_permissions.push(*permission);
            changed = true;
        }
    }
    changed
}

fn read_json_string_field(path: &std::path::Path, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn mark_oci_tree(cas: &BlobCas, manifest_digest: &str, kept: &mut HashSet<String>) {
    let Ok(hex) = parse_sha256_digest(manifest_digest) else {
        return;
    };
    kept.insert(hex.clone());
    let Ok(Some(bytes)) = cas.read_verified(&hex) else {
        return;
    };
    let Ok(validated) = parse_and_validate_manifest(&bytes, Some(&hex)) else {
        return;
    };
    kept.insert(validated.config_digest);
    for layer in validated.layers {
        kept.insert(layer.digest_hex);
    }
}
