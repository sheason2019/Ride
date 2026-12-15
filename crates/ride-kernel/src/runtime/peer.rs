//! Peer runtime state, `(bundle, module)` sandbox isolation, and module lifecycle.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::{broadcast, watch};

use super::sync::{BundleModulesUpdated, BundleSyncState, SyncedModule, spawn_sync_loop};
use super::{
    AbortGuard, ConnectionState, KernelBootError, KernelConfig, KernelRuntime, KernelRuntimeInner,
    RuntimeMode, boot_orchestrator,
};
use crate::auth::ClientCredential;
use crate::bundle::{ModuleLoader, PeerBundleModuleEntry};
use crate::host::RidePaths;
use crate::wasm::{Bus, DangerousPermission, KernelError, NodeRole, Placement};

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

pub(crate) struct PeerState {
    pub(crate) credential: ClientCredential,
    pub(crate) mounted: Mutex<HashMap<(String, String), MountedModule>>,
    pub(crate) connection_state: watch::Sender<ConnectionState>,
    pub(crate) sync_state: watch::Sender<BundleSyncState>,
    pub(crate) modules: watch::Receiver<Vec<SyncedModule>>,
    pub(crate) modules_tx: watch::Sender<Vec<SyncedModule>>,
    pub(crate) applied_generation: AtomicU64,
    pub(crate) modules_updated_tx: broadcast::Sender<BundleModulesUpdated>,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) _sync_abort: AbortGuard,
}

impl PeerState {
    pub(crate) fn new(credential: ClientCredential, weak: Weak<KernelRuntimeInner>) -> Self {
        let (connection_state, _) = watch::channel(ConnectionState::Connecting);
        let (sync_state, _) = watch::channel(BundleSyncState::Connecting);
        let (modules_tx, modules) = watch::channel(Vec::new());
        let (modules_updated_tx, _) = broadcast::channel(32);
        let sync_abort = spawn_sync_loop(weak);
        Self {
            credential,
            mounted: Mutex::new(HashMap::new()),
            connection_state,
            sync_state,
            modules,
            modules_tx,
            applied_generation: AtomicU64::new(0),
            modules_updated_tx,
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            _sync_abort: sync_abort,
        }
    }

    pub(crate) fn mounted_entries(&self) -> Vec<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn matches_entry(&self, entry: &PeerBundleModuleEntry) -> bool {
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

    pub(crate) fn mounted_entry(&self, bundle: &str, module: &str) -> Option<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(bundle.to_string(), module.to_string()))
            .cloned()
    }

    /// Loads or hot-swaps a peer WASM module inside its isolated
    /// `(bundle, module)` sandbox directory with its optional unpacked `assets_dir`.
    pub(crate) async fn load_or_reload(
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
        let resolved_sandbox = bus
            .module_sandbox_for(&entry.bundle, module_name)
            .unwrap_or_else(|| paths.module_sandbox(&entry.bundle, module_name));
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
    pub(crate) async fn unload(
        &self,
        bus: &Bus,
        bundle: &str,
        module: &str,
    ) -> Result<(), KernelError> {
        if bus.mounted_order(module).is_some() {
            bus.unmount(module).await.map_err(KernelError::Transport)?;
        }
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(bundle.to_string(), module.to_string()));
        Ok(())
    }
}

pub(crate) async fn start_peer(
    config: KernelConfig,
    remote_url: String,
) -> Result<KernelRuntime, KernelBootError> {
    let credential = match config.credential {
        Some(cred) => cred,
        None => ClientCredential::key(&config.paths)
            .map_err(|err| KernelBootError::Auth(err.to_string()))?,
    };
    let orchestrator = boot_orchestrator(
        &config.paths,
        NodeRole::Peer,
        Some((credential.clone(), config.allow_takeover)),
        config.extensions,
    )
    .await
    .map_err(KernelBootError::Wasm)?;
    let bus = orchestrator.bus();
    if let Some(connections) = orchestrator.connections() {
        connections.spawn_remote(bus.clone(), remote_url.clone());
    }
    let inner = Arc::new_cyclic(|weak| KernelRuntimeInner {
        role: NodeRole::Peer,
        url: remote_url,
        paths: config.paths,
        orchestrator,
        bus,
        mode: RuntimeMode::Peer(PeerState::new(credential, weak.clone())),
    });
    Ok(KernelRuntime { inner })
}
