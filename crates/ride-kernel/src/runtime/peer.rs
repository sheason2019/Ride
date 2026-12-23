//! Peer runtime state, per-module sandbox isolation, and module lifecycle.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::{broadcast, watch};

use super::sync::{BundleModulesUpdated, BundleSyncState, SyncedModule, spawn_sync_loop};
use super::{
    AbortGuard, BootSession, ConnectionState, KernelBootError, KernelConfig, KernelRuntime,
    KernelRuntimeInner, RuntimeMode, boot_orchestrator,
};
use crate::auth::ClientCredential;
use crate::bundle::channel::BundleChannelState;
use crate::bundle::{ModuleLoader, PeerBundleModuleEntry, storage_key};
use crate::host::RidePaths;
use crate::wasm::{Bus, DangerousPermission, KernelError, NodeRole};

#[derive(Debug, Clone, PartialEq)]
pub struct MountedModule {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    pub provides: Vec<String>,
    pub wasm_sha256: String,
    pub assets_sha256: Option<String>,
    pub approved: Vec<DangerousPermission>,
    pub capabilities: Vec<String>,
    pub sandbox_dir: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub peer_entry: PeerBundleModuleEntry,
}

pub(crate) struct PeerState {
    pub(crate) mounted: Mutex<HashMap<String, MountedModule>>,
    pub(crate) bundle_state: Arc<BundleChannelState>,
    pub(crate) connection_state: watch::Sender<ConnectionState>,
    pub(crate) sync_state: watch::Sender<BundleSyncState>,
    pub(crate) modules: watch::Receiver<Vec<SyncedModule>>,
    pub(crate) modules_tx: watch::Sender<Vec<SyncedModule>>,
    pub(crate) applied_generation: AtomicU64,
    pub(crate) modules_updated_tx: broadcast::Sender<BundleModulesUpdated>,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) zpeer: OnceLock<Arc<crate::zenoh_net::ZenohPeer>>,
    pub(crate) sync_abort: OnceLock<AbortGuard>,
}

impl PeerState {
    pub(crate) fn new(bus: &Bus) -> Self {
        let bundle_state = Arc::new(BundleChannelState::new(bus));
        let (connection_state, _) = watch::channel(ConnectionState::Connecting);
        let (sync_state, _) = watch::channel(BundleSyncState::Connecting);
        let (modules_tx, modules) = watch::channel(Vec::new());
        let (modules_updated_tx, _) = broadcast::channel(32);
        Self {
            mounted: Mutex::new(HashMap::new()),
            bundle_state,
            connection_state,
            sync_state,
            modules,
            modules_tx,
            applied_generation: AtomicU64::new(0),
            modules_updated_tx,
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            zpeer: OnceLock::new(),
            sync_abort: OnceLock::new(),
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
            .get(&entry.id)
            .is_some_and(|mounted| {
                mounted.wasm_sha256 == entry.wasm_sha256
                    && mounted.assets_sha256 == entry.assets_sha256
                    && mounted.approved == entry.approved
                    && mounted.capabilities == entry.manifest.capabilities
                    && mounted.provides == entry.manifest.provides
                    && mounted.version == entry.version
            })
    }

    pub(crate) fn mounted_entry(&self, id: &str) -> Option<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Loads or hot-swaps a peer WASM module inside its isolated
    /// per-module sandbox directory with its optional unpacked `assets_dir`.
    /// When the compiled component hits memory or `.cwasm` disk cache, the
    /// raw `.wasm` blob is never read from CAS.
    pub(crate) async fn load_or_reload(
        &self,
        bus: &Bus,
        paths: &RidePaths,
        loader: &Arc<ModuleLoader>,
        entry: &PeerBundleModuleEntry,
        assets_dir: Option<PathBuf>,
        prefetched_bytes: Option<Vec<u8>>,
    ) -> Result<(PathBuf, Option<PathBuf>), KernelError> {
        let sk = storage_key(&entry.id);
        let sandbox_dir = paths.module_sandbox(&entry.id);
        std::fs::create_dir_all(&sandbox_dir)
            .map_err(|err| KernelError::Transport(format!("{}: {err}", sandbox_dir.display())))?;
        let loader_bg = Arc::clone(loader);
        let entry_bg = entry.clone();
        let assets_bg = assets_dir.clone();
        let paths_bg = paths.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let mut prefetched = prefetched_bytes;
            let sha = entry_bg.wasm_sha256.clone();
            let id = entry_bg.id.clone();
            loader_bg.prepare_peer_module(
                &entry_bg.manifest,
                &entry_bg.approved,
                assets_bg,
                &entry_bg.wasm_sha256,
                move || match prefetched.take() {
                    Some(bytes) => Ok(bytes),
                    None => crate::bundle::cache::peer_blob_cas(&paths_bg)
                        .read_verified(&sha)?
                        .ok_or_else(|| format!("cached wasm blob `{sha}` missing for `{id}`")),
                },
            )
        })
        .await
        .map_err(|err| KernelError::Transport(format!("peer prepare worker failed: {err}")))?
        .map_err(KernelError::Transport)?;
        if bus.is_mounted(&entry.id) {
            bus.swap(&entry.id, prepared)
                .await
                .map_err(KernelError::Transport)?;
        } else {
            bus.mount(prepared).await.map_err(KernelError::Transport)?;
        }
        let resolved_sandbox = bus
            .module_sandbox_for(&entry.id)
            .unwrap_or_else(|| sandbox_dir.clone());
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                entry.id.clone(),
                MountedModule {
                    id: entry.id.clone(),
                    storage_key: sk,
                    version: entry.version.clone(),
                    provides: entry.manifest.provides.clone(),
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
    pub(crate) async fn unload(&self, bus: &Bus, id: &str) -> Result<(), KernelError> {
        if bus.is_mounted(id) {
            bus.unmount(id).await.map_err(KernelError::Transport)?;
        }
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        Ok(())
    }
}

pub(crate) async fn start_peer(
    config: KernelConfig,
    remote_url: String,
) -> Result<KernelRuntime, KernelBootError> {
    let locator =
        crate::zenoh_net::normalize_locator(&remote_url).map_err(KernelBootError::Wasm)?;
    let credential = match config.credential {
        Some(cred) => cred,
        None => ClientCredential::key(&config.paths)
            .map_err(|err| KernelBootError::Auth(err.to_string()))?,
    };
    let shared_state = match config.shared_state {
        Some(store) => store,
        None => crate::shared_state::SharedStateStore::open(config.paths.state_file())
            .map_err(KernelBootError::Wasm)?,
    };
    let connect_id = config
        .connect_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(crate::zenoh_net::fresh_connect_id);
    let peer_uid = crate::zenoh_net::format_peer_uid(&connect_id);
    let opened = crate::zenoh_net::ZenohPeer::open_session(&locator, &credential)
        .await
        .map_err(KernelBootError::Wasm)?;
    let (bus_session, network_attached) = match &opened.session {
        Some(session) => (session.clone(), true),
        None => (crate::wasm::bus::open_local_session(), false),
    };
    let orchestrator = boot_orchestrator(
        &config.paths,
        NodeRole::Peer,
        Some((credential.clone(), config.allow_takeover)),
        BootSession {
            session: bus_session,
            node_seg: crate::zenoh_net::protocol::peer_node_seg(&peer_uid),
            connect_id,
            network_attached,
        },
        config.extensions,
        Some(Arc::clone(&shared_state)),
        None,
    )
    .await
    .map_err(KernelBootError::Wasm)?;
    let bus = orchestrator.bus();
    let takeover_hook: Option<crate::zenoh_net::peer::TakeoverHook> =
        config.allow_takeover.then(|| {
            let paths = config.paths.clone();
            let hook: crate::zenoh_net::peer::TakeoverHook = Arc::new(move |locator: String| {
                let paths = paths.clone();
                Box::pin(async move {
                    if crate::host::lock::running_daemon_url(&paths).is_some() {
                        return;
                    }
                    if crate::host::lock::last_daemon_port(&paths)
                        .is_some_and(|p| !locator.ends_with(&format!(":{p}")))
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    }
                    let _ = super::center::ensure_embedded_in(&paths).await;
                })
            });
            hook
        });
    let zpeer =
        crate::zenoh_net::ZenohPeer::attach(bus.clone(), opened, peer_uid, takeover_hook).await;
    let peer_bus = bus.clone();
    let inner = Arc::new(KernelRuntimeInner {
        role: NodeRole::Peer,
        urls: vec![locator],
        paths: config.paths,
        orchestrator,
        bus,
        shared_state: Some(shared_state),
        mode: RuntimeMode::Peer(PeerState::new(&peer_bus)),
    });
    if let RuntimeMode::Peer(peer) = &inner.mode {
        let _ = peer.zpeer.set(zpeer);
        let _ = peer.sync_abort.set(spawn_sync_loop(Arc::downgrade(&inner)));
    }
    Ok(KernelRuntime { inner })
}
