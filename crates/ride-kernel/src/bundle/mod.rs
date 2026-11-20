//! Code bundle installation: what a guest may hand the daemon, what lands on
//! disk, and what the host remembers about it.
//!
//! A code bundle is a zip holding `bundle.json` and the `*.wasm` files it
//! names — the same shape `host::mount_external_bundles` loads a directory in.
//! Installing one is three separate jobs, one per module here:
//!
//! * [`archive`] unpacks the zip: entry count, per-file and total byte caps,
//!   a path whitelist, and the check that separates a code bundle from an
//!   agent data bundle (which is the other thing this daemon accepts as a zip).
//! * [`state`] is the host-side record — `enabled`, `approved`, `order`,
//!   `sha256` — in `bundles/<name>/state.json`, above the guest's sandbox so
//!   a bundle can neither read nor rewrite what it was allowed to do.
//! * [`install`] is the choreography: staging directory, atomic rename,
//!   upgrade-vs-install, and the mount that only happens once the declared
//!   dangerous permissions are approved.
//!
//! The guest-side lifecycle hooks live in `wasm/host/actor.rs` and the
//! per-instance store wiring in `wasm.rs`'s `host` module that owns
//! `HostState`. The door a client knocks on — install,
//! list, toggle, remove, and `/api/version` — is [`http`], the kernel's own
//! Axum routes; its driver here is the [`ModuleLoader`] the host puts on the
//! [`Bus`] at boot.

use std::path::PathBuf;

use crate::host::RidePaths;
use crate::wasm::{BundlePermissions, DangerousPermission, ModuleTarget, WasmRuntime};

mod archive;
pub(crate) mod http;
mod install;
mod state;

pub use archive::{MAX_BUNDLE_ARTIFACT_BYTES, MAX_BUNDLE_ENTRIES};
pub use install::{BundleReport, ModuleLoader};
pub use state::{BundleSource, BundleState};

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

/// The name the daemon's own engine answers to. It is an ordinary bundle name
/// now — an engine is installed, replaced and listed like any other code
/// bundle — but two operations stay refused on it, because they would take the
/// daemon's only core module out of the table and leave nothing to serve the
/// request that asked: see [`engine_may_not_disappear`].
pub const RIDE_STD_NAME: &str = "ride-std";
/// The module inside the bundle that IS the daemon's engine: the only one
/// that carries an engine identity when the bundle is installed.
/// The workspace module: the one whose init probes an install, and whose
/// name the daemon's own routes resolve to.
pub const RIDE_STD_MODULE_NAME: &str = "ride-std-workspace";

/// Why `ride-std` may be replaced but never removed or switched off.
///
/// Installing a new engine is recoverable: the old one keeps serving until the
/// replacement's `init` says it opened the workspace, and installing again — or
/// deleting `bundles/ride-std/` and restarting — puts a working engine back.
/// Unmounting is not: the core module leaves the routing table, every door on
/// the daemon answers `no module handles …` from that moment, and there is no
/// instance left to ask for a replacement. So the two calls that would do it
/// are refused by name, which is a statement about the daemon's shape rather
/// than about who is calling: nothing is being protected from a user here.
pub fn engine_may_not_disappear(operation: &str) -> String {
    format!(
        "`{RIDE_STD_NAME}` is the daemon's own engine and may not be {operation}: \
         that would leave nothing to serve the next request. Install a new engine to \
         replace it, or delete `bundles/{RIDE_STD_NAME}/` and restart to fall back to \
         the one this binary carries"
    )
}

/// The dangerous permissions a manifest declares that have not been approved
/// yet: what `install` reports as `pending`, and what keeps a bundle from
/// mounting. Order follows the declaration so the report reads like the
/// manifest did.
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

/// The directories one installed bundle owns. `code` is the artifact (the
/// unpacked zip: `bundle.json` plus the wasm files), `data` is the guest's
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
    pub target: ModuleTarget,
}

impl LoaderContext {
    pub fn new(runtime: WasmRuntime, paths: RidePaths, target: ModuleTarget) -> Self {
        Self {
            runtime,
            paths,
            target,
        }
    }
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
    fn the_daemons_own_engine_is_an_ordinary_bundle_name() {
        // It is installed, replaced and listed like any other code bundle; what
        // it may not do is disappear, and that is refused at the two calls that
        // would unmount it rather than at the name.
        assert!(valid_bundle_name(RIDE_STD_NAME).is_ok());
        let refusal = engine_may_not_disappear("removed");
        assert!(refusal.contains(RIDE_STD_NAME), "{refusal}");
        assert!(refusal.contains("Install a new engine"), "{refusal}");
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
