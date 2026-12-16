//! Code bundle installation: what a guest may hand the daemon, what lands on
//! disk, and what the host remembers about it.
//!
//! A code bundle is an OCI Image Layout (directory or `.oci.tar` archive)
//! holding `bundle.json` as its config and the `*.wasm` files it names as
//! layers — the same shape `host::mount_external_bundles` loads a directory in.
//! Installing one involves:
//!
//! * [`archive`] holds the size caps and the path whitelist every unpack path
//!   obeys; [`layout`] reads and verifies the OCI layout.
//! * [`state`] is the host-side record — `module_approvals`,
//!   `channel_approvals`, `disabled_modules`, `source` — in
//!   `bundles/<name>/state.json`, above the guest's sandbox so a bundle can
//!   neither read nor rewrite what its modules were allowed to do.
//! * [`install`] is the choreography: staging directory, atomic rename,
//!   upgrade-vs-install, and mounting every active module whose declared
//!   dangerous permissions are approved.
//!
//! The guest-side lifecycle hooks live in `wasm/host/actor.rs` and the
//! per-instance store wiring in `wasm.rs`'s `host` module that owns
//! `HostState`. The door a client knocks on — install, list, toggle, remove,
//! and the version report — is [`channel`], a native `BusModule` on the
//! `kernel::bundles` channel; its driver here is the [`ModuleLoader`] the host
//! puts on the [`Bus`] at boot.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::host::RidePaths;
use crate::wasm::{
    BundleManifest, BundlePermissions, ChannelApproval, DangerousPermission, ModuleManifest,
    NodeRole, WasmRuntime,
};

/// Per-module dangerous permissions keyed by module name.
pub type ModuleApprovalMap = BTreeMap<String, Vec<DangerousPermission>>;

/// Per-module cross-bundle channel approvals keyed by module name.
pub type ChannelApprovalMap = BTreeMap<String, Vec<ChannelApproval>>;

mod archive;
pub mod cas;
pub mod catalog;
pub mod channel;
mod channel_peer;
mod distribute;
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
pub use install::{BundleReport, ModuleLoader};
pub use layout::{is_oci_layout_path, is_oci_tar_path};
pub use lifecycle::GcReport;
pub use oci::{RemoteBundlePreview, is_oci_spec};
pub use oci_contract::{MAX_ASSETS_ARCHIVE_ENTRIES, unpack_assets_tar_gz};
pub use pack::{
    LocalBundlePayload, pack_bundle_dir_to_oci_tar, pack_bundle_dir_to_oci_tar_with_digest,
    pack_oci_layout_dir_to_tar, prepare_local_install,
};
pub use state::{BundleSource, BundleState};

/// Returns `true` when `raw` looks like a remote OCI reference or GitHub spec.
pub fn is_remote_spec(raw: &str) -> bool {
    oci::is_oci_spec(raw)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerBundleModuleEntry {
    pub bundle: String,
    pub version: String,
    pub manifest: crate::wasm::ModuleManifest,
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

/// One installed bundle as every client reads it: the record on disk
/// (`module_approvals`, `channel_approvals`, `disabled_modules`, `source`,
/// `installed_at`) joined with the manifest inside `code/`.
///
/// This is the listing shape the bundle channel sends and every shell draws —
/// one struct, so the TUI and the GUI cannot disagree about what "running"
/// means. `enabled` is true when at least one module in the bundle is
/// effectively running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleView {
    pub name: String,
    pub version: String,
    pub enabled: bool,
    /// Per-module unapproved dangerous permissions. Modules listed here wait in
    /// `pending` while zero-permission or already-approved sibling modules run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_modules: ModuleApprovalMap,
    /// Per-module unapproved cross-bundle `override` or core `aspect` channel
    /// subscriptions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_channel_approvals: ChannelApprovalMap,
    /// The module names the manifest declares.
    pub modules: Vec<String>,
    /// The modules the user switched off one by one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_modules: Vec<String>,
    /// One row per declared module, carrying its own switch/permission state
    /// and what it is made of, so a shell can draw per-module switches and
    /// approvals without re-parsing the manifest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_views: Vec<BundleModuleView>,
    /// Whether this bundle is part of the platform rather than an optional
    /// add-on: shells use it to disable the stop/remove controls.
    pub essential: bool,
    pub order: usize,
    pub source: BundleSource,
    pub installed_at: String,
    pub last_error: Option<String>,
}

/// One declared module as a listing draws it. `enabled` is true iff the
/// module is not explicitly `disabled`, its `pending` permissions are empty,
/// and its `pending_channel_approvals` are empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleModuleView {
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub declared: Vec<DangerousPermission>,
    #[serde(default)]
    pub approved: Vec<DangerousPermission>,
    #[serde(default)]
    pub pending: Vec<DangerousPermission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_channel_approvals: Vec<ChannelApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_channel_approvals: Vec<ChannelApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_channel_approvals: Vec<ChannelApproval>,
    pub has_assets: bool,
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

/// What one dangerous permission grants, in one sentence. The cost of these
/// differs by orders of magnitude, which is why approval is item by item and
/// why the sentence a person reads is written once, here.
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

/// Seed a bundle into a home from a plain directory holding `bundle.json` and
/// the wasm files it names. This is how a shell that ships a bundle as an asset
/// (a mobile app, a first-run GUI) puts it where the kernel's disk loader finds
/// it: no install archive, no session, no running daemon needed. All permissions
/// the manifest declares are approved — shipping the bytes is the trust act.
/// Re-seeding an identical version is a no-op; a new version replaces the code.
pub fn seed_bundle_from_dir(paths: &RidePaths, source_dir: &std::path::Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(source_dir.join("bundle.json"))
        .map_err(|err| format!("{}: {err}", source_dir.join("bundle.json").display()))?;
    let manifest = BundleManifest::parse(&raw).map_err(|err| format!("bundle.json: {err}"))?;
    valid_bundle_name(&manifest.name)?;
    let dirs = install_dirs(paths, &manifest.name);
    // If the same version is already installed, leave it alone.
    if let Ok(Some(existing)) = BundleState::load(&dirs.join("state.json"))
        && existing.version == manifest.version
        && dirs.join("code").join("bundle.json").is_file()
    {
        return Ok(());
    }
    let canon_source = source_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", source_dir.display()))?;
    let staging = BundleDirs::staging_root(paths).join(format!(".seed-{}", manifest.name));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|err| err.to_string())?;
    let copy_result = (|| -> Result<(), String> {
        std::fs::copy(source_dir.join("bundle.json"), staging.join("bundle.json"))
            .map_err(|err| err.to_string())?;
        let mut copied = std::collections::HashSet::new();
        for wasm in manifest.modules.iter().filter_map(|m| m.wasm.as_deref()) {
            let rel = archive::safe_relative(wasm)?;
            if copied.insert(rel.clone()) {
                let src = confined_source_file(&canon_source, source_dir, &rel)?;
                let dst = staging.join(&rel);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
                }
                link_or_copy(&src, &dst).map_err(|err| err.to_string())?;
            }
        }
        let mut copied_asset_dirs = std::collections::HashSet::new();
        for assets_str in manifest
            .modules
            .iter()
            .filter_map(|m| m.normalized_assets())
        {
            let assets_rel = archive::safe_relative(&assets_str)?;
            if copied_asset_dirs.insert(assets_rel.clone()) {
                copy_confined_dir(
                    &canon_source,
                    &source_dir.join(&assets_rel),
                    &staging.join(&assets_rel),
                )?;
            }
        }
        Ok(())
    })();
    if let Err(err) = copy_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    let code = dirs.join("code");
    if code.exists() {
        std::fs::remove_dir_all(&code).map_err(|err| err.to_string())?;
    }
    if let Some(parent) = code.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::rename(&staging, &code).map_err(|err| err.to_string())?;
    let mut state = BundleState::new(manifest.name.clone(), manifest.version.clone());
    state.module_approvals = manifest.declared_module_permissions();
    state.channel_approvals = manifest.declared_module_channel_approvals();
    state.save(&dirs.join("state.json"))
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
            "symlink `{}` is not permitted in bundle",
            candidate.display()
        ));
    }
    let canon = candidate
        .canonicalize()
        .map_err(|err| format!("{}: {err}", candidate.display()))?;
    if !canon.starts_with(canon_root) || !canon.is_file() {
        return Err(format!(
            "path `{}` escapes bundle root",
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
            "symlink `{}` is not permitted in bundle",
            src_dir.display()
        ));
    }
    let canon_dir = src_dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", src_dir.display()))?;
    if !canon_dir.starts_with(canon_root) || !canon_dir.is_dir() {
        return Err(format!(
            "ui assets `{}` escape bundle root",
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
            .ok_or_else(|| "non-utf8 entry name in bundle ui".to_string())?;
        archive::safe_relative(name_str)?;
        let src_path = entry.path();
        let dst_path = dst_dir.join(name_str);
        let entry_meta = std::fs::symlink_metadata(&src_path)
            .map_err(|err| format!("{}: {err}", src_path.display()))?;
        if entry_meta.file_type().is_symlink() {
            return Err(format!(
                "symlink `{}` is not permitted in bundle ui",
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

fn install_dirs(paths: &RidePaths, name: &str) -> std::path::PathBuf {
    paths.root().join("bundles").join(name)
}

/// The rules a bundle name must follow, checked before anything is written
/// down: it becomes a directory name, and [`RidePaths::bundle_sandbox`]
/// rewrites everything outside `[A-Za-z0-9_-]` to `_`, so `a/b` and `a_b`
/// would share one sandbox. This rejects the collision instead of relying on
/// the rewrite to hide it.
pub fn valid_bundle_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!(
            "a bundle name must be 1 to 64 characters, got `{name}`"
        ));
    }
    let mut chars = name.chars();
    let first = chars.next().expect("checked non-empty");
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "a bundle name must start with a lowercase letter or digit, got `{name}`"
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "a bundle name may only use lowercase letters, digits, `.`, `_`, `-`, got `{name}`"
        ));
    }
    Ok(())
}

/// The dangerous permissions a module declares that have not been approved
/// yet: what `install` reports per module in `pending`, and what keeps that
/// module from mounting. Order follows the declaration so the report reads
/// like the manifest did.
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

/// Approved permissions recorded for `module`, intersected with what `module`
/// still declares in the installed manifest.
pub fn module_approved_permissions(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<DangerousPermission> {
    state
        .module_approvals
        .get(&module.name)
        .map(|approved| module.effective_permissions(approved).dangerous)
        .unwrap_or_default()
}

/// Dangerous permissions declared by `module` that have not been approved yet.
pub fn module_pending_permissions(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<DangerousPermission> {
    let approved = module_approved_permissions(module, state);
    pending_permissions(&module.permissions, &approved)
}

/// Cross-bundle channel approvals recorded for `module`, intersected with what
/// `module` currently declares in `state.name`.
pub fn module_approved_channel_approvals(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<ChannelApproval> {
    let required = module.required_channel_approvals(&state.name);
    state
        .channel_approvals
        .get(&module.name)
        .map(|approved| {
            required
                .into_iter()
                .filter(|item| approved.contains(item))
                .collect()
        })
        .unwrap_or_default()
}

/// Cross-bundle channel approvals declared by `module` that remain unapproved.
pub fn module_pending_channel_approvals(
    module: &ModuleManifest,
    state: &BundleState,
) -> Vec<ChannelApproval> {
    let approved = module_approved_channel_approvals(module, state);
    module
        .required_channel_approvals(&state.name)
        .into_iter()
        .filter(|item| !approved.contains(item))
        .collect()
}

/// Whether `module` is effectively active: not explicitly disabled, every
/// dangerous permission it declares is approved, and every cross-bundle
/// `override`/core `aspect` channel approval it requires is granted.
pub fn module_effectively_enabled(module: &ModuleManifest, state: &BundleState) -> bool {
    !state.disabled_modules.contains(&module.name)
        && module_pending_permissions(module, state).is_empty()
        && module_pending_channel_approvals(module, state).is_empty()
}

/// All modules in `manifest` that still have unapproved dangerous permissions.
pub fn bundle_pending_permissions(
    manifest: &BundleManifest,
    state: &BundleState,
) -> ModuleApprovalMap {
    let mut out = BTreeMap::new();
    for module in &manifest.modules {
        let pending = module_pending_permissions(module, state);
        if !pending.is_empty() {
            out.insert(module.name.clone(), pending);
        }
    }
    out
}

/// All modules in `manifest` that still have unapproved cross-bundle channel
/// interceptions/overrides.
pub fn bundle_pending_channel_approvals(
    manifest: &BundleManifest,
    state: &BundleState,
) -> ChannelApprovalMap {
    let mut out = BTreeMap::new();
    for module in &manifest.modules {
        let pending = module_pending_channel_approvals(module, state);
        if !pending.is_empty() {
            out.insert(module.name.clone(), pending);
        }
    }
    out
}

/// Whether at least one module in `manifest` is effectively active.
pub fn bundle_has_active_modules(manifest: &BundleManifest, state: &BundleState) -> bool {
    manifest
        .modules
        .iter()
        .any(|module| module_effectively_enabled(module, state))
}

/// The directories one installed bundle owns. `code` is the artifact (the
/// unpacked OCI archive: `bundle.json` plus the wasm files), `data` is the guest's
/// sandbox and outlives every uninstall that is not a purge, and `staging` is
/// where an unpack lands before one atomic rename makes it the artifact.
pub struct BundleDirs {
    pub root: PathBuf,
}

impl BundleDirs {
    pub fn new(paths: &RidePaths, name: &str) -> Self {
        Self {
            root: paths.root().join("bundles").join(name),
        }
    }

    pub fn bundles_root(paths: &RidePaths) -> PathBuf {
        paths.root().join("bundles")
    }

    /// Where an unpack is built before it is committed. One directory per
    /// attempt, so a failure cleans up by removing exactly one path.
    pub fn staging_root(paths: &RidePaths) -> PathBuf {
        Self::bundles_root(paths).join(".staging")
    }

    pub fn code(&self) -> PathBuf {
        self.root.join("code")
    }

    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state.json")
    }
}

/// The loader a [`Bus`] carries: everything installing needs that a `Bus` does
/// not hold. The runtime compiles, the paths say where a bundle lives, and the
/// target decides which of a bundle's modules belong on this table.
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

    /// The `BundleContext` to prepare one module of a bundle with.
    pub fn bundle_context(
        &self,
        name: &str,
        module_name: &str,
        assets_dir: Option<PathBuf>,
        approved: &[DangerousPermission],
    ) -> crate::wasm::BundleContext {
        let mut ctx = crate::wasm::BundleContext::new(
            name,
            self.paths.module_sandbox(name, module_name),
            BundlePermissions {
                dangerous: approved.to_vec(),
            },
        )
        .with_role(self.role)
        .with_module_name(module_name)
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
    fn a_bundle_name_may_not_collide_with_its_sandbox_neighbour() {
        assert!(valid_bundle_name("hello-bundle").is_ok());
        assert!(valid_bundle_name("a.b_c-d1").is_ok());
        assert!(valid_bundle_name("a/b").is_err());
        assert!(valid_bundle_name("a_b").is_ok());
        assert!(valid_bundle_name("Upper").is_err());
        assert!(valid_bundle_name("-leading").is_err());
        assert!(valid_bundle_name("").is_err());
        assert!(valid_bundle_name(&"x".repeat(65)).is_err());
    }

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
