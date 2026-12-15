//! Peer WASM runtime, `(bundle, module)` sandbox isolation, lifecycle
//! management, and capability authorization for scoped module calls.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use ride_kernel::bundle::{ModuleLoader, PeerBundleModuleEntry};
use ride_kernel::host::{Daemon, RidePaths};
use ride_kernel::module_channel::ModuleAddress;
use ride_kernel::wasm::{DangerousPermission, Placement};
use ride_kernel::{Bus, KernelError};

use crate::sync::SyncedModule;

/// Generic flush channel broadcast to mounted peer and embedded-daemon modules.
pub const CLIENT_FLUSH_CHANNEL: &str = "kernel::flush";

#[derive(Debug, Clone, PartialEq)]
pub struct MountedModule {
    pub bundle: String,
    pub version: String,
    pub module: String,
    pub wasm_sha256: String,
    pub assets_sha256: Option<String>,
    pub approved: Vec<DangerousPermission>,
    pub capabilities: Vec<String>,
    pub sandbox_dir: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub peer_entry: PeerBundleModuleEntry,
}

#[derive(Default)]
pub struct ClientModuleRuntime {
    mounted: Mutex<HashMap<(String, String), MountedModule>>,
}

impl ClientModuleRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolves the isolated `(bundle, module)` sandbox directory.
    pub fn sandbox_for(&self, bus: &Bus, paths: &RidePaths, bundle: &str, module: &str) -> PathBuf {
        bus.module_sandbox_for(bundle, module)
            .unwrap_or_else(|| paths.module_sandbox(bundle, module))
    }

    pub fn mounted_entries(&self) -> Vec<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub fn matches_entry(&self, entry: &PeerBundleModuleEntry) -> bool {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(entry.bundle.clone(), entry.manifest.name.clone()))
            .is_some_and(|mounted| {
                mounted.wasm_sha256 == entry.wasm_sha256
                    && mounted.assets_sha256 == entry.assets_sha256
                    && mounted.approved == entry.approved
                    && mounted.capabilities == entry.manifest.capabilities
                    && mounted.version == entry.version
            })
    }

    pub fn mounted_entry(&self, bundle: &str, module: &str) -> Option<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(bundle.to_string(), module.to_string()))
            .cloned()
    }

    /// Loads or hot-swaps a peer WASM module inside its isolated
    /// `(bundle, module)` sandbox directory with its optional unpacked `assets_dir`.
    pub async fn load_or_reload(
        &self,
        bus: &Bus,
        paths: &RidePaths,
        loader: &ModuleLoader,
        entry: &PeerBundleModuleEntry,
        assets_dir: Option<PathBuf>,
        bytes: &[u8],
    ) -> Result<(PathBuf, Option<PathBuf>), KernelError> {
        let module_name = &entry.manifest.name;
        let sandbox_dir = paths.module_sandbox(&entry.bundle, module_name);
        std::fs::create_dir_all(&sandbox_dir)
            .map_err(|err| KernelError::Transport(format!("{}: {err}", sandbox_dir.display())))?;
        let prepared = loader
            .prepare_peer_module(
                &entry.bundle,
                &entry.manifest,
                &entry.approved,
                assets_dir.clone(),
                bytes,
            )
            .map_err(KernelError::Transport)?;
        if bus.mounted_order(module_name).is_some() {
            bus.swap(module_name, prepared)
                .await
                .map_err(KernelError::Transport)?;
        } else {
            bus.mount(Placement::Fresh, prepared)
                .await
                .map_err(KernelError::Transport)?;
        }
        let resolved_sandbox = self.sandbox_for(bus, paths, &entry.bundle, module_name);
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (entry.bundle.clone(), module_name.clone()),
                MountedModule {
                    bundle: entry.bundle.clone(),
                    version: entry.version.clone(),
                    module: module_name.clone(),
                    wasm_sha256: entry.wasm_sha256.clone(),
                    assets_sha256: entry.assets_sha256.clone(),
                    approved: entry.approved.clone(),
                    capabilities: entry.manifest.capabilities.clone(),
                    sandbox_dir: resolved_sandbox.clone(),
                    assets_dir: assets_dir.clone(),
                    peer_entry: entry.clone(),
                },
            );
        Ok((resolved_sandbox, assets_dir))
    }

    /// Unmounts a peer module and removes its runtime tracking entry while
    /// preserving its persistent sandbox directory on disk.
    pub async fn unload(&self, bus: &Bus, bundle: &str, module: &str) -> Result<(), KernelError> {
        if bus.mounted_order(module).is_some() {
            bus.unmount(module).await.map_err(KernelError::Transport)?;
        }
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(bundle.to_string(), module.to_string()));
        Ok(())
    }

    /// Broadcasts a generic flush signal to all mounted peer modules and any
    /// embedded daemon orchestrator.
    pub async fn flush(&self, bus: &Bus) {
        bus.broadcast(CLIENT_FLUSH_CHANNEL, "host", "\"Flush\"".to_string())
            .await;
        if let Some(orch) = Daemon::embedded_orchestrator() {
            orch.bus()
                .broadcast(CLIENT_FLUSH_CHANNEL, "host", "\"Flush\"".to_string())
                .await;
        }
    }
}

pub fn capability_matches(
    declared: &[String],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
) -> bool {
    let same_module = caller == target;
    let same_bundle = caller.bundle == target.bundle;
    let prefixes: &[&str] = match kind {
        "ext_http" => &["ext_http", "ext.http"],
        "module_rpc" => &["module_rpc", "rpc"],
        "module_stream" => &["module_stream"],
        _ => &[kind],
    };
    for cap in declared {
        if cap == "*" {
            return true;
        }
        for prefix in prefixes {
            if cap == &format!("{prefix}:*") {
                return true;
            }
            if same_module && cap == &format!("{prefix}:self") {
                return true;
            }
            if cap == &format!("{prefix}:{}/*", target.bundle) {
                return true;
            }
            if cap == &format!("{prefix}:{}/{}", target.bundle, target.module) {
                return true;
            }
            if same_bundle && cap == &format!("{prefix}:{}", target.module) {
                return true;
            }
        }
    }
    false
}

/// Verifies that `caller` is allowed to invoke `kind` on `target`.
/// Host-trusted callers (`host` / `shell`) bypass module capability sandboxing.
pub fn authorize_module_call(
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
    modules: &[SyncedModule],
) -> Result<(), KernelError> {
    if caller.bundle == "host" || caller.bundle == "shell" {
        return Ok(());
    }
    let mut any_active = false;
    let mut matched = false;
    for m in modules
        .iter()
        .filter(|e| e.bundle == caller.bundle && e.module == caller.module)
    {
        any_active = true;
        if capability_matches(&m.capabilities, caller, target, kind) {
            matched = true;
            break;
        }
    }
    if !any_active {
        return Err(KernelError::Http {
            status: 403,
            message: format!(
                "module `{}::{}` is not active",
                caller.bundle, caller.module
            ),
        });
    }
    if matched {
        return Ok(());
    }
    Err(KernelError::Http {
        status: 403,
        message: format!(
            "capability denied ({kind}) for module `{}::{}` -> `{}::{}`",
            caller.bundle, caller.module, target.bundle, target.module
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matches_self_bundle_wildcard_and_rpc_prefixes() {
        let m1_caps = vec!["ext_http:self".to_string(), "rpc:self".to_string()];
        let m2_caps = vec!["ext_http:b2/*".to_string(), "rpc:b2/api".to_string()];
        let m1 = ModuleAddress::new("b1", "m1");
        let m2 = ModuleAddress::new("b1", "m2");
        let b2_api = ModuleAddress::new("b2", "api");
        let b2_other = ModuleAddress::new("b2", "other");

        assert!(capability_matches(&m1_caps, &m1, &m1, "ext_http"));
        assert!(capability_matches(&m1_caps, &m1, &m1, "module_rpc"));
        assert!(!capability_matches(&m1_caps, &m1, &m2, "ext_http"));
        assert!(!capability_matches(&m1_caps, &m1, &b2_api, "module_rpc"));

        assert!(capability_matches(&m2_caps, &m2, &b2_api, "ext_http"));
        assert!(capability_matches(&m2_caps, &m2, &b2_other, "ext_http"));
        assert!(capability_matches(&m2_caps, &m2, &b2_api, "module_rpc"));
        assert!(!capability_matches(&m2_caps, &m2, &b2_other, "module_rpc"));
    }
}
