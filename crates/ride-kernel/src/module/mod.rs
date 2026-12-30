//! Single-module OCI package installation, CAS staging, approvals, and listings
//! (`1 OCI Package = 1 Module`).
//!
//! Each installed package lives at `<home>/modules/<storage_key>/`:
//! - `code/module.json` (+ optional `.wasm`, unpacked `assets/`, `.oci-assets.json`)
//! - `state.json` (`STATE_FORMAT = 3`, host-owned approvals/disabled/source)
//!
//! Guest persistent sandbox data lives separately at `<home>/sandboxes/<storage_key>/`
//! and outlives uninstalls unless `--purge`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::host::RidePaths;
use crate::permissions::{
    DefaultPermission, PermissionDecision, PermissionDefinitionView, PermissionGrantView,
    PermissionGrants, lookup_grant, resolve_channel_definition,
};
use crate::wasm::{ModuleManifest, NodeRole, WasmRuntime};

pub(crate) mod archive;
pub(crate) mod cache;
pub mod candidates;
pub mod cas;
pub mod channel;
mod deps;
pub(crate) mod distribute;
pub use crate::identity;
mod install;
pub(crate) mod install_helpers;
mod layout;
mod lifecycle;
pub mod oci;
pub mod oci_auth;
pub(crate) mod oci_contract;
mod pack;
mod state;

pub use archive::{MAX_MODULE_ARTIFACT_BYTES, safe_relative};
pub use candidates::{
    CANDIDATE_CACHE_FORMAT, CANDIDATE_CONFIG_SECTION, CANDIDATE_SCHEMA_VERSION, CandidateCatalog,
    CandidateCatalogSnapshot, CandidateInstallStatus, CandidateModuleEntry, CandidateModuleView,
    CandidateSourceConfig, CandidateSourceView, load_candidate_sources,
    pack_candidate_catalog_to_oci_tar_with_digest,
};
pub use channel::{MODULES_CHANNEL, ModuleChangeNotice, ModuleRpcExt};
pub use identity::{
    CanonicalId, KERNEL_ORIGIN, PackageDependency, SemVer, canonicalize_channel,
    channel_pattern_matches, compile_address_template, is_wildcard_channel, parse_channel_pattern,
    pattern_specificity_key, storage_key, version_satisfies,
};
pub use install::{BatchInstallItem, BatchInstallReport, ModuleLoader, ModuleReport};
pub use layout::{is_oci_layout_path, is_oci_tar_path};
pub use lifecycle::GcReport;
pub use oci::{RemoteModulePreview, is_oci_spec};
pub use oci_contract::{
    MAX_ASSETS_ARCHIVE_ENTRIES, MAX_CANDIDATE_CATALOG_BYTES, OCI_EMPTY_CONFIG_MEDIA_TYPE,
    OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, RIDE_ASSETS_LAYER_MEDIA_TYPE,
    RIDE_CANDIDATE_MEDIA_TYPE, RIDE_MODULE_METADATA_MEDIA_TYPE, RIDE_WASM_MEDIA_TYPE,
    WASM_CONFIG_MEDIA_TYPE, WasmComponentMeta, WasmOciConfig, inspect_wasm_component_meta,
    unpack_assets_tar_gz,
};
pub use pack::{
    LocalModulePayload, pack_module_dir_to_oci_tar, pack_module_dir_to_oci_tar_with_digest,
    pack_module_dir_to_oci_tar_with_digest_and_cache, pack_oci_layout_dir_to_tar,
    prepare_local_install, snapshot_watch_tree,
};
pub use state::{ModuleSource, ModuleState, STATE_FORMAT};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerModuleEntry {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    pub manifest: ModuleManifest,
    #[serde(default)]
    pub grants: PermissionGrants,
    #[serde(default)]
    pub wasm_sha256: String,
    #[serde(default)]
    pub wasm_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_sha256: Option<String>,
    #[serde(default)]
    pub assets_size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeerModuleManifest {
    #[serde(default)]
    pub generation: u64,
    pub modules: Vec<PeerModuleEntry>,
}

pub use crate::foundation::{is_valid_sha256_hex, sha256_hex};

/// One installed OCI module package as every shell renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleView {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub protocol: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shells: BTreeMap<String, String>,
    pub enabled: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default = "state::default_explicit")]
    pub explicit: bool,
    #[serde(default)]
    pub is_meta: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PackageDependency>,
    /// Permissions defined (owned) by this module for other modules to consume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defined_permissions: Vec<PermissionDefinitionView>,
    /// Permissions requested by this module with resolved metadata and grant state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_permissions: Vec<PermissionGrantView>,
    /// Canonical permission IDs that currently block activation (`install` policy, non-optional).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_permissions: Vec<String>,
    #[serde(default)]
    pub has_wasm: bool,
    #[serde(default)]
    pub has_assets: bool,
    pub essential: bool,
    pub order: usize,
    pub source: ModuleSource,
    pub installed_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub last_error: Option<String>,
}

/// Seed a module package into a home from a plain directory holding `module.json`
/// and optional `.wasm` / `assets/`. All declared `uses` permissions are approved —
/// shipping the bytes is the trust act.
pub fn seed_module_from_dir(paths: &RidePaths, source_dir: &std::path::Path) -> Result<(), String> {
    let manifest_path = source_dir.join(archive::MANIFEST);
    let bundled = crate::asyncapi::bundle::bundle_manifest_file(
        &manifest_path,
        Some(&paths.asyncapi_oci_cache()),
    )
    .map_err(|err| format!("{}: {err}", manifest_path.display()))?;
    let manifest =
        ModuleManifest::parse(&bundled.json).map_err(|err| format!("module.json: {err}"))?;
    let dirs = ModuleDirs::new(paths, &manifest.id);
    if let Ok(Some(existing)) = ModuleState::load(&dirs.state())
        && existing.version == manifest.version
        && dirs.code().join(archive::MANIFEST).is_file()
    {
        return Ok(());
    }
    let canon_source = source_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", source_dir.display()))?;
    let staging =
        ModuleDirs::staging_root(paths).join(format!(".seed-{}", storage_key(&manifest.id)));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|err| err.to_string())?;
    let copy_result = (|| -> Result<(), String> {
        std::fs::write(staging.join(archive::MANIFEST), bundled.json.as_bytes())
            .map_err(|err| err.to_string())?;
        if source_dir.join(archive::LICENSE).exists() {
            let src = confined_source_file(
                &canon_source,
                source_dir,
                std::path::Path::new(archive::LICENSE),
            )?;
            link_or_copy(&src, &staging.join(archive::LICENSE)).map_err(|err| err.to_string())?;
        }
        if let Some(wasm) = manifest.wasm.as_deref() {
            let rel = archive::safe_relative(wasm)?;
            let src = confined_source_file(&canon_source, source_dir, &rel)?;
            let dst = staging.join(&rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
            link_or_copy(&src, &dst).map_err(|err| err.to_string())?;
        }
        if let Some(assets_str) = manifest.normalized_assets() {
            let assets_rel = archive::safe_relative(&assets_str)?;
            copy_confined_dir(
                &canon_source,
                &source_dir.join(&assets_rel),
                &staging.join(&assets_rel),
            )?;
        }
        Ok(())
    })();
    if let Err(err) = copy_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    let code = dirs.code();
    if code.exists() {
        std::fs::remove_dir_all(&code).map_err(|err| err.to_string())?;
    }
    if let Some(parent) = code.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::rename(&staging, &code).map_err(|err| err.to_string())?;
    let mut state = ModuleState::new(&manifest.id, &manifest.version);
    if let Some(spec) = manifest.compiled_asyncapi() {
        for (op, _) in spec.external_access_operations() {
            state
                .permission_grants
                .insert(op.pattern.clone(), PermissionDecision::Allow);
        }
    }
    state.save(&dirs.state())
}

pub(crate) fn confined_source_file(
    canon_root: &std::path::Path,
    source_root: &std::path::Path,
    rel: &std::path::Path,
) -> Result<PathBuf, String> {
    let candidate = source_root.join(rel);
    let meta = std::fs::symlink_metadata(&candidate)
        .map_err(|err| format!("{}: {err}", candidate.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "symlink `{}` is not permitted in module package",
            candidate.display()
        ));
    }
    let canon = candidate
        .canonicalize()
        .map_err(|err| format!("{}: {err}", candidate.display()))?;
    if !canon.starts_with(canon_root) || !canon.is_file() {
        return Err(format!(
            "path `{}` escapes module package root",
            candidate.display()
        ));
    }
    Ok(canon)
}

pub(crate) fn copy_confined_dir(
    canon_root: &std::path::Path,
    src_dir: &std::path::Path,
    dst_dir: &std::path::Path,
) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(src_dir)
        .map_err(|err| format!("{}: {err}", src_dir.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "symlink `{}` is not permitted in module package",
            src_dir.display()
        ));
    }
    let canon_dir = src_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", src_dir.display()))?;
    if !canon_dir.starts_with(canon_root) || !canon_dir.is_dir() {
        return Err(format!(
            "ui assets `{}` escape module package root",
            src_dir.display()
        ));
    }
    std::fs::create_dir_all(dst_dir).map_err(|err| err.to_string())?;
    let entries =
        std::fs::read_dir(src_dir).map_err(|err| format!("{}: {err}", src_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let file_name = entry.file_name();
        let name_str = file_name
            .to_str()
            .ok_or_else(|| "non-utf8 entry name in module ui".to_string())?;
        archive::safe_relative(name_str)?;
        let src_path = entry.path();
        let dst_path = dst_dir.join(name_str);
        let entry_meta = std::fs::symlink_metadata(&src_path)
            .map_err(|err| format!("{}: {err}", src_path.display()))?;
        if entry_meta.file_type().is_symlink() {
            return Err(format!(
                "symlink `{}` is not permitted in module ui",
                src_path.display()
            ));
        }
        if entry_meta.is_dir() {
            copy_confined_dir(canon_root, &src_path, &dst_path)?;
        } else if entry_meta.is_file() {
            link_or_copy(&src_path, &dst_path).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn link_or_copy(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    match std::fs::hard_link(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => std::fs::copy(src, dst).map(|_| ()),
    }
}

pub fn module_defined_permissions(module: &ModuleManifest) -> Vec<PermissionDefinitionView> {
    let Some(spec) = module.compiled_asyncapi() else {
        return Vec::new();
    };
    spec.operations
        .iter()
        .filter(|op| op.is_authority())
        .map(|op| {
            let ch = &spec.channels[op.channel_idx];
            PermissionDefinitionView {
                id: op.pattern.clone(),
                provider: module.id.clone(),
                description: ch.description.clone(),
                default_permission: ch.default_permission,
                allow_list: ch.allow_list.clone(),
                mode: op.mode,
            }
        })
        .collect()
}

pub fn module_grant_views(
    module: &ModuleManifest,
    state: &ModuleState,
    all_defs: &[PermissionDefinitionView],
) -> Vec<PermissionGrantView> {
    let Some(spec) = module.compiled_asyncapi() else {
        return Vec::new();
    };
    let mut views = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (op, _ch) in spec.external_access_operations() {
        if !seen.insert(op.pattern.clone()) {
            continue;
        }
        let def = resolve_channel_definition(&op.pattern, all_defs);
        let (provider, description, default_permission, in_allow_list) = match def {
            Some(d) => {
                let allowed_by_list = d.allow_list.iter().any(|id| id == &module.id);
                (
                    d.provider,
                    d.description,
                    d.default_permission,
                    allowed_by_list,
                )
            }
            None => (
                String::new(),
                String::new(),
                DefaultPermission::Reject,
                false,
            ),
        };
        let decision = lookup_grant(&state.permission_grants, &op.pattern);
        let satisfied = if crate::permissions::requires_wasi_reinstantiate(&op.pattern) {
            decision == Some(PermissionDecision::Allow)
        } else {
            matches!(
                decision,
                Some(PermissionDecision::Allow | PermissionDecision::Ask)
            )
        };
        let pending = !op.optional
            && !in_allow_list
            && matches!(
                default_permission,
                DefaultPermission::Approve | DefaultPermission::Reject
            )
            && !satisfied;
        views.push(PermissionGrantView {
            permission: op.pattern.clone(),
            provider,
            description,
            reason: op.summary.clone(),
            default_permission,
            in_allow_list,
            optional: op.optional,
            decision,
            pending,
        });
    }
    views
}

pub fn module_pending_permissions(
    module: &ModuleManifest,
    state: &ModuleState,
    all_defs: &[PermissionDefinitionView],
) -> Vec<String> {
    module_grant_views(module, state, all_defs)
        .into_iter()
        .filter(|g| g.pending)
        .map(|g| g.permission)
        .collect()
}

/// Whether the module package is effectively active: not disabled and all
/// required `install`-policy permissions approved.
pub fn module_effectively_enabled(
    module: &ModuleManifest,
    state: &ModuleState,
    all_defs: &[PermissionDefinitionView],
) -> bool {
    !state.disabled && module_pending_permissions(module, state, all_defs).is_empty()
}

/// Directories of one installed OCI module package under `<home>/modules/<storage_key>/`.
pub struct ModuleDirs {
    pub root: PathBuf,
}

impl ModuleDirs {
    pub fn new(paths: &RidePaths, id: &str) -> Self {
        Self {
            root: Self::modules_root(paths).join(storage_key(id)),
        }
    }

    pub fn from_dir_name(paths: &RidePaths, dir_name: &str) -> Self {
        Self {
            root: Self::modules_root(paths).join(dir_name),
        }
    }

    pub fn modules_root(paths: &RidePaths) -> PathBuf {
        paths.modules_dir()
    }

    pub fn staging_root(paths: &RidePaths) -> PathBuf {
        Self::modules_root(paths).join(".staging")
    }

    pub fn code(&self) -> PathBuf {
        self.root.join("code")
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state.json")
    }
}

#[derive(Clone)]
pub struct LoaderContext {
    pub runtime: WasmRuntime,
    pub paths: RidePaths,
    pub role: NodeRole,
}

impl LoaderContext {
    pub fn new(runtime: WasmRuntime, paths: RidePaths, role: NodeRole) -> Self {
        Self {
            runtime,
            paths,
            role,
        }
    }

    /// Build a sandboxed [`ModuleContext`] for executing `module_id`.
    pub fn module_context(
        &self,
        module_id: &str,
        assets_dir: Option<PathBuf>,
        grants: &PermissionGrants,
    ) -> crate::wasm::ModuleContext {
        let mut ctx = crate::wasm::ModuleContext::new(
            module_id,
            self.paths.module_sandbox(module_id),
            grants.clone(),
        )
        .with_role(self.role)
        .with_paths(self.paths.clone());
        if let Some(assets) = assets_dir {
            ctx = ctx.with_assets_dir(assets);
        }
        ctx
    }
}

pub fn mount_module_loader(orch: &crate::wasm::Orchestrator, loader: std::sync::Arc<ModuleLoader>) {
    orch.set_loader_any(loader);
    if orch.role() == NodeRole::Central && !orch.is_mounted("host/modules") {
        let _ = orch.mount_local(std::sync::Arc::new(channel::ModuleControlModule));
    }
    crate::permission_broker::mount_permission_control(orch);
}

pub fn bus_loader(bus: &crate::wasm::Bus) -> Option<std::sync::Arc<ModuleLoader>> {
    bus.loader_any()?.downcast::<ModuleLoader>().ok()
}

#[cfg(all(test, feature = "mq-zenoh"))]
fn build_test_fixture_wasm(fixture_dir: &str, artifact_name: &str) -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture_dir);
    let artifact = dir.join("target/wasm32-wasip3/release").join(artifact_name);
    let sources = [
        dir.join("src/lib.rs"),
        dir.join("wit/kernel.wit"),
        dir.join("Cargo.toml"),
    ];
    let stale = match std::fs::metadata(&artifact) {
        Ok(meta) => {
            let built = meta.modified().expect("artifact mtime");
            sources.iter().any(|source| {
                std::fs::metadata(source)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|edited| edited > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip3"])
            .output()
            .unwrap_or_else(|e| panic!("cargo runs for {fixture_dir} fixture: {e}"));
        assert!(
            output.status.success(),
            "{fixture_dir} fixture build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).unwrap_or_else(|e| panic!("{artifact_name} reads: {e}"))
}

#[cfg(all(test, feature = "mq-zenoh"))]
pub(crate) fn test_network_listener_wasm() -> Vec<u8> {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES
        .get_or_init(|| build_test_fixture_wasm("network-listener", "network_listener.wasm"))
        .clone()
}

#[cfg(all(test, feature = "mq-zenoh"))]
pub(crate) fn test_http_echo_wasm() -> Vec<u8> {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES
        .get_or_init(|| build_test_fixture_wasm("http-echo", "http_echo.wasm"))
        .clone()
}
