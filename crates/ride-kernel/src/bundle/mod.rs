//! Single-module OCI package installation, CAS staging, approvals, and listings
//! (`1 OCI Package = 1 Module`).
//!
//! Each installed package lives at `<home>/modules/<storage_key>/`:
//! - `code/module.json` (+ optional `.wasm`, unpacked `assets/`, `.oci-assets.json`)
//! - `state.json` (`STATE_FORMAT = 4`, host-owned approvals/disabled/source)
//!
//! Guest persistent sandbox data lives separately at `<home>/sandboxes/<storage_key>/`
//! and outlives uninstalls unless `--purge`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::host::RidePaths;
use crate::wasm::{
    BundlePermissions, ChannelApproval, DangerousPermission, ModuleManifest, NodeRole, WasmRuntime,
};

mod archive;
pub mod cas;
pub mod catalog;
pub mod channel;
mod channel_peer;
mod distribute;
pub mod identity;
mod install;
mod install_helpers;
mod layout;
mod lifecycle;
pub mod oci;
pub mod oci_auth;
mod oci_contract;
pub mod oci_verify;
mod pack;
mod publish;
mod state;

pub use archive::{MAX_BUNDLE_ARTIFACT_BYTES, safe_relative};
pub use catalog::{BundleCatalogConfig, BundleCatalogEntry, load_catalog, resolve_bundle_alias};
pub use channel::{
    BUNDLE_PUBLISH_CHANNEL, BUNDLES_CHANNEL, BundleChangeNotice, BundlePublishFile,
    BundlePublishReply, BundlePublishRequest, KernelBundleModule, PeerBundleModule,
};
pub use identity::{
    CanonicalId, InterfaceId, KERNEL_ORIGIN, PackageDependency, ProvidedInterface, SemVer,
    canonicalize_channel, channel_origin, is_ext_channel, parse_channel, parse_interface_target,
    resolve_channel, resolve_channel_pattern, storage_key, valid_host_module_id,
};
pub use install::{BundleReport, ModuleLoader};
pub use layout::{is_oci_layout_path, is_oci_tar_path};
pub use lifecycle::GcReport;
pub use oci::{RemoteBundlePreview, is_oci_spec};
pub use oci_contract::{
    MAX_ASSETS_ARCHIVE_ENTRIES, OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE,
    RIDE_ASSETS_LAYER_MEDIA_TYPE, RIDE_MODULE_METADATA_MEDIA_TYPE, RIDE_WASM_MEDIA_TYPE,
    WASM_CONFIG_MEDIA_TYPE, WasmComponentMeta, WasmOciConfig, inspect_wasm_component_meta,
    unpack_assets_tar_gz,
};
pub use pack::{
    LocalBundlePayload, pack_module_dir_to_oci_tar, pack_module_dir_to_oci_tar_with_digest,
    pack_oci_layout_dir_to_tar, prepare_local_install,
};
pub use state::{BundleSource, BundleState, STATE_FORMAT};

/// Returns `true` when `raw` looks like a remote OCI reference or GitHub spec.
pub fn is_remote_spec(raw: &str) -> bool {
    oci::is_oci_spec(raw)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerBundleModuleEntry {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    pub manifest: ModuleManifest,
    #[serde(default)]
    pub approved: Vec<DangerousPermission>,
    #[serde(default)]
    pub wasm_sha256: String,
    #[serde(default)]
    pub wasm_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_size: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeerBundleManifest {
    #[serde(default)]
    pub generation: u64,
    pub modules: Vec<PeerBundleModuleEntry>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// One installed OCI module package as every shell renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleView {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    pub enabled: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub is_meta: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PackageDependency>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_permissions: Vec<DangerousPermission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_permissions: Vec<DangerousPermission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_permissions: Vec<DangerousPermission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_channel_approvals: Vec<ChannelApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_channel_approvals: Vec<ChannelApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_channel_approvals: Vec<ChannelApproval>,
    #[serde(default)]
    pub has_wasm: bool,
    #[serde(default)]
    pub has_assets: bool,
    pub essential: bool,
    pub order: usize,
    pub source: BundleSource,
    pub installed_at: String,
    pub last_error: Option<String>,
}

/// The one spelling of a dangerous permission, parsed from the name a
/// manifest, a CLI flag, or a wire request uses.
pub fn parse_permission(name: &str) -> Result<DangerousPermission, String> {
    match name {
        "host_fs" => Ok(DangerousPermission::HostFs),
        "host_exec" => Ok(DangerousPermission::HostExec),
        "host_env" => Ok(DangerousPermission::HostEnv),
        "host_net" => Ok(DangerousPermission::HostNet),
        other => Err(format!(
            "`{other}` is not a dangerous permission: expected host_fs, host_exec, host_env, or host_net"
        )),
    }
}

/// The manifest spelling of a dangerous permission: the inverse of
/// [`parse_permission`].
pub fn permission_name(permission: DangerousPermission) -> &'static str {
    match permission {
        DangerousPermission::HostFs => "host_fs",
        DangerousPermission::HostExec => "host_exec",
        DangerousPermission::HostEnv => "host_env",
        DangerousPermission::HostNet => "host_net",
    }
}

/// What one dangerous permission grants, in one sentence.
pub fn describe_permission(permission: DangerousPermission) -> &'static str {
    match permission {
        DangerousPermission::HostFs => {
            "read and write the host filesystem (the real root, as /host)"
        }
        DangerousPermission::HostExec => "run host processes (bash, stdio)",
        DangerousPermission::HostEnv => "read host environment variables",
        DangerousPermission::HostNet => "reach the network",
    }
}

/// Seed a module package into a home from a plain directory holding `module.json`
/// and optional `.wasm` / `assets/`. All permissions & channel hooks declared are
/// approved — shipping the bytes is the trust act.
pub fn seed_bundle_from_dir(paths: &RidePaths, source_dir: &std::path::Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(source_dir.join(archive::MANIFEST))
        .map_err(|err| format!("{}: {err}", source_dir.join(archive::MANIFEST).display()))?;
    let manifest = ModuleManifest::parse(&raw).map_err(|err| format!("module.json: {err}"))?;
    let dirs = BundleDirs::new(paths, &manifest.id);
    if let Ok(Some(existing)) = BundleState::load(&dirs.state())
        && existing.version == manifest.version
        && dirs.code().join(archive::MANIFEST).is_file()
    {
        return Ok(());
    }
    let canon_source = source_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", source_dir.display()))?;
    let staging =
        BundleDirs::staging_root(paths).join(format!(".seed-{}", storage_key(&manifest.id)));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|err| err.to_string())?;
    let copy_result = (|| -> Result<(), String> {
        std::fs::copy(
            source_dir.join(archive::MANIFEST),
            staging.join(archive::MANIFEST),
        )
        .map_err(|err| err.to_string())?;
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
    let mut state = BundleState::new(&manifest.id, &manifest.version);
    state.approved_permissions = manifest.permissions.dangerous.clone();
    state.approved_channels = manifest.required_channel_approvals();
    state.save(&dirs.state())
}

fn confined_source_file(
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

pub fn pending_permissions(
    required: &BundlePermissions,
    approved: &[DangerousPermission],
) -> Vec<DangerousPermission> {
    required
        .dangerous
        .iter()
        .copied()
        .filter(|permission| !approved.contains(permission))
        .collect()
}

pub fn module_approved_permissions(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<DangerousPermission> {
    module
        .effective_permissions(&state.approved_permissions)
        .dangerous
}

pub fn module_pending_permissions(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<DangerousPermission> {
    pending_permissions(&module.permissions, &state.approved_permissions)
}

pub fn module_approved_channel_approvals(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<ChannelApproval> {
    module
        .required_channel_approvals()
        .into_iter()
        .filter(|item| state.approved_channels.contains(item))
        .collect()
}

pub fn module_pending_channel_approvals(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<ChannelApproval> {
    module
        .required_channel_approvals()
        .into_iter()
        .filter(|item| !state.approved_channels.contains(item))
        .collect()
}

/// Whether the module package is effectively active: not disabled, all
/// declared dangerous permissions approved, and all required channel hooks approved.
pub fn module_effectively_enabled(module: &ModuleManifest, state: &BundleState) -> bool {
    !state.disabled
        && module_pending_permissions(module, state).is_empty()
        && module_pending_channel_approvals(module, state).is_empty()
}

/// Directories of one installed OCI module package under `<home>/modules/<storage_key>/`.
pub struct BundleDirs {
    pub root: PathBuf,
}

impl BundleDirs {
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
    pub client_auth: Option<crate::auth::ClientCredential>,
    pub allow_takeover: bool,
}

impl LoaderContext {
    pub fn new(runtime: WasmRuntime, paths: RidePaths, role: NodeRole) -> Self {
        Self {
            runtime,
            paths,
            role,
            client_auth: None,
            allow_takeover: false,
        }
    }

    pub fn with_client(
        mut self,
        credential: crate::auth::ClientCredential,
        allow_takeover: bool,
    ) -> Self {
        self.client_auth = Some(credential);
        self.allow_takeover = allow_takeover;
        self
    }

    /// Build a sandboxed [`BundleContext`] for executing `module_id`.
    pub fn bundle_context(
        &self,
        module_id: &str,
        assets_dir: Option<PathBuf>,
        approved: &[DangerousPermission],
    ) -> crate::wasm::BundleContext {
        let mut ctx = crate::wasm::BundleContext::new(
            module_id,
            self.paths.module_sandbox(module_id),
            BundlePermissions {
                dangerous: approved.to_vec(),
            },
        )
        .with_role(self.role)
        .with_paths(self.paths.clone())
        .with_embedded_takeover(self.allow_takeover);
        if let Some(assets) = assets_dir {
            ctx = ctx.with_assets_dir(assets);
        }
        if let Some(credential) = &self.client_auth {
            ctx = ctx.with_client_auth(credential.clone());
        }
        ctx
    }
}

#[cfg(test)]
pub(crate) fn test_network_listener_wasm() -> Vec<u8> {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES
        .get_or_init(|| {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/network-listener");
            let artifact = dir.join("target/wasm32-wasip2/release/network_listener.wasm");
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
                    .args([
                        "build",
                        "--release",
                        "--target",
                        "wasm32-wasip2",
                        "--offline",
                    ])
                    .output()
                    .expect("cargo runs for network-listener fixture");
                assert!(
                    output.status.success(),
                    "network-listener fixture build failed:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            std::fs::read(&artifact).expect("network_listener.wasm reads")
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_is_what_is_declared_and_not_approved() {
        let required = BundlePermissions {
            dangerous: vec![
                DangerousPermission::HostFs,
                DangerousPermission::HostExec,
                DangerousPermission::HostNet,
            ],
        };
        assert_eq!(
            pending_permissions(&required, &[DangerousPermission::HostExec]),
            vec![DangerousPermission::HostFs, DangerousPermission::HostNet]
        );
        assert!(pending_permissions(&required, &required.dangerous).is_empty());
    }
}
