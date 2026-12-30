//! Peer runtime state, per-module sandbox isolation, and module lifecycle.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::{broadcast, watch};

use super::sync::{ModuleSyncState, ModulesUpdated, SyncedModule, spawn_sync_loop};
use super::{
    AbortGuard, BootSession, ConnectionState, KernelBootError, KernelConfig, KernelRuntime,
    KernelRuntimeInner, RuntimeMode, ShellStatsHook, boot_orchestrator,
};
use crate::auth::PeerCredential;
use crate::host::RidePaths;
use crate::module::channel::ModuleChannelState;
use crate::module::{ModuleLoader, ModuleRpcExt, PeerModuleEntry, storage_key};
use crate::permission_broker::PermissionChannelState;
use crate::permissions::{PermissionGrants, grants_allow, requires_wasi_reinstantiate};
use crate::wasm::{Bus, KernelError, NodeRole};

#[derive(Debug, Clone, PartialEq)]
pub struct MountedModule {
    pub assets_root: Option<PathBuf>,
    pub sandbox_dir: PathBuf,
    pub peer_origin_url: Option<String>,
    pub central_origin_url: Option<String>,
    pub peer_entry: PeerModuleEntry,
}

impl std::ops::Deref for MountedModule {
    type Target = PeerModuleEntry;

    fn deref(&self) -> &Self::Target {
        &self.peer_entry
    }
}

impl std::ops::DerefMut for MountedModule {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.peer_entry
    }
}

pub(crate) struct PeerState {
    pub(crate) mounted: Arc<Mutex<HashMap<String, MountedModule>>>,
    pub(crate) module_state: Arc<ModuleChannelState>,
    pub(crate) permission_state: Arc<PermissionChannelState>,
    pub(crate) connection_state: watch::Sender<ConnectionState>,
    pub(crate) sync_state: watch::Sender<ModuleSyncState>,
    pub(crate) modules: watch::Receiver<Vec<SyncedModule>>,
    pub(crate) modules_tx: watch::Sender<Vec<SyncedModule>>,
    pub(crate) applied_generation: AtomicU64,
    pub(crate) modules_updated_tx: broadcast::Sender<ModulesUpdated>,
    pub(crate) last_sync_warning: watch::Sender<Option<String>>,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) zpeer: OnceLock<Arc<crate::zenoh_net::ZenohPeer>>,
    pub(crate) sync_abort: OnceLock<AbortGuard>,
    pub(crate) resource_report_abort: OnceLock<AbortGuard>,
    pub(crate) http_base_url: String,
    pub(crate) http_gate: crate::zenoh_net::http_server::PeerHttpGate,
    pub(crate) http_server: Mutex<Option<crate::zenoh_net::http_server::KernelHttpServer>>,
    pub(crate) shell_name: Option<String>,
}

pub(crate) struct PreparedPeerModule {
    pub(crate) prepared: Arc<dyn crate::wasm::BusModule>,
    pub(crate) assets_root: Option<PathBuf>,
    pub(crate) sandbox_dir: PathBuf,
}

impl PeerState {
    pub(crate) fn new(
        bus: &Bus,
        http_listeners: Vec<tokio::net::TcpListener>,
        http_base_url: String,
        central_proxy: Option<crate::zenoh_net::http_server::CentralProxy>,
        shell_name: Option<String>,
    ) -> Self {
        let mounted: Arc<Mutex<HashMap<String, MountedModule>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let http_gate = crate::zenoh_net::http_server::PeerHttpGate::new();
        let http_bus = bus.clone();
        let http_server = crate::zenoh_net::http_server::KernelHttpServer::spawn(
            http_listeners,
            crate::zenoh_net::http_server::GatewayMode::Peer {
                gate: http_gate.clone(),
                central_proxy,
            },
            Arc::new(move |sk| http_bus.http_handler_by_storage_key(sk)),
        );
        let module_state = Arc::new(ModuleChannelState::new(bus));
        let permission_state = Arc::new(PermissionChannelState::new(bus));
        let (connection_state, _) = watch::channel(ConnectionState::Connecting);
        let (sync_state, _) = watch::channel(ModuleSyncState::Connecting);
        let (modules_tx, modules) = watch::channel(Vec::new());
        let (modules_updated_tx, _) = broadcast::channel(32);
        let (last_sync_warning, _) = watch::channel(None);
        Self {
            mounted,
            module_state,
            permission_state,
            connection_state,
            sync_state,
            modules,
            modules_tx,
            applied_generation: AtomicU64::new(0),
            modules_updated_tx,
            last_sync_warning,
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            zpeer: OnceLock::new(),
            sync_abort: OnceLock::new(),
            resource_report_abort: OnceLock::new(),
            http_base_url,
            http_gate,
            http_server: Mutex::new(Some(http_server)),
            shell_name,
        }
    }

    pub(crate) fn module_origin_url(&self, storage_key: &str) -> Option<String> {
        self.http_gate.origin_url(&self.http_base_url, storage_key)
    }

    pub(crate) fn mounted_entries(&self) -> Vec<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn matches_entry(
        &self,
        bus: &Bus,
        paths: &RidePaths,
        entry: &PeerModuleEntry,
        central_origin_url: Option<&str>,
    ) -> bool {
        let mut guard = self.mounted.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mounted) = guard.get_mut(&entry.id) else {
            return false;
        };
        let assets_present = match entry.assets_sha256.as_deref().filter(|s| !s.is_empty()) {
            Some(sha) => {
                mounted.assets_root.as_ref().is_some_and(|dir| dir.is_dir())
                    && crate::module::cache::has_cached_assets(&paths.peer_assets_cache(), sha)
            }
            None => true,
        };
        let wasi_grants_unchanged = |a: &PermissionGrants, b: &PermissionGrants| {
            a.keys()
                .chain(b.keys())
                .filter(|perm| requires_wasi_reinstantiate(perm))
                .all(|perm| grants_allow(a, perm) == grants_allow(b, perm))
        };
        let unchanged = mounted.wasm_sha256 == entry.wasm_sha256
            && mounted.assets_sha256 == entry.assets_sha256
            && assets_present
            && mounted.central_origin_url.as_deref() == central_origin_url
            && wasi_grants_unchanged(&mounted.grants, &entry.grants)
            && mounted.peer_entry.manifest == entry.manifest
            && mounted.version == entry.version;
        if unchanged {
            if mounted.grants != entry.grants {
                mounted.grants = entry.grants.clone();
                bus.replace_module_grants(
                    &crate::wasm::ModuleKey::new(&entry.id),
                    entry.grants.clone(),
                );
            }
            mounted.peer_entry = entry.clone();
        }
        unchanged
    }

    pub(crate) fn mounted_entry(&self, id: &str) -> Option<MountedModule> {
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Prepares (resolves assets and compiles/deserializes) a peer WASM module
    /// inside its isolated per-module sandbox directory. When the compiled
    /// component hits memory or `.cwasm` disk cache, the raw `.wasm` blob is
    /// never read from CAS.
    pub(crate) async fn prepare_entry(
        &self,
        paths: &RidePaths,
        loader: &Arc<ModuleLoader>,
        entry: &PeerModuleEntry,
        prefetched_bytes: Option<Vec<u8>>,
    ) -> Result<PreparedPeerModule, KernelError> {
        let sandbox_dir = paths.module_sandbox(&entry.id);
        std::fs::create_dir_all(&sandbox_dir)
            .map_err(|err| KernelError::Transport(format!("{}: {err}", sandbox_dir.display())))?;
        let assets_root = match entry.assets_sha256.as_deref().filter(|s| !s.is_empty()) {
            Some(sha) => {
                let root = paths.peer_assets_cache();
                if !crate::module::cache::has_cached_assets(&root, sha) {
                    return Err(KernelError::Transport(format!(
                        "cached assets blob `{sha}` missing for `{}`",
                        entry.id
                    )));
                }
                let dir = crate::module::cache::assets_cache_dir(&root, sha).ok_or_else(|| {
                    KernelError::Transport(format!(
                        "invalid assets sha256 `{sha}` for `{}`",
                        entry.id
                    ))
                })?;
                Some(dir)
            }
            None => None,
        };
        let loader_bg = Arc::clone(loader);
        let entry_bg = entry.clone();
        let paths_bg = paths.clone();
        let assets_root_bg = assets_root.clone();
        let prepared = crate::wasm::wasm_executor()
            .spawn_blocking(move || {
                let mut prefetched = prefetched_bytes;
                let sha = entry_bg.wasm_sha256.clone();
                let id = entry_bg.id.clone();
                loader_bg.prepare_peer_module(
                    &entry_bg.manifest,
                    &entry_bg.grants,
                    assets_root_bg.as_deref(),
                    &entry_bg.wasm_sha256,
                    move || match prefetched.take() {
                        Some(bytes) => Ok(bytes),
                        None => crate::module::cache::peer_blob_cas(&paths_bg)
                            .read_verified(&sha)?
                            .ok_or_else(|| format!("cached wasm blob `{sha}` missing for `{id}`")),
                    },
                )
            })
            .await
            .map_err(|err| KernelError::Transport(format!("peer prepare worker failed: {err}")))?
            .map_err(KernelError::Transport)?;
        Ok(PreparedPeerModule {
            prepared,
            assets_root,
            sandbox_dir,
        })
    }

    pub(crate) async fn mount_prepared(
        &self,
        bus: &Bus,
        entry: &PeerModuleEntry,
        central_origin_url: Option<String>,
        prepared: PreparedPeerModule,
    ) -> Result<PathBuf, KernelError> {
        let sk = storage_key(&entry.id);
        let PreparedPeerModule {
            prepared,
            assets_root,
            sandbox_dir,
        } = prepared;
        if bus.is_mounted(&entry.id) {
            bus.swap(&entry.id, prepared)
                .await
                .map_err(KernelError::Transport)?;
        } else {
            bus.mount(prepared).await.map_err(KernelError::Transport)?;
        }
        let peer_origin_url = bus
            .http_handler_by_storage_key(&sk)
            .is_some()
            .then(|| self.module_origin_url(&sk))
            .flatten();
        let resolved_sandbox = bus
            .module_sandbox_for(&entry.id)
            .unwrap_or_else(|| sandbox_dir.clone());
        self.mounted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                entry.id.clone(),
                MountedModule {
                    assets_root,
                    sandbox_dir: resolved_sandbox.clone(),
                    peer_origin_url,
                    central_origin_url,
                    peer_entry: entry.clone(),
                },
            );
        Ok(resolved_sandbox)
    }

    /// Loads or hot-swaps a peer WASM module inside its isolated
    /// per-module sandbox directory.
    pub(crate) async fn load_or_reload(
        &self,
        bus: &Bus,
        paths: &RidePaths,
        loader: &Arc<ModuleLoader>,
        entry: &PeerModuleEntry,
        central_origin_url: Option<String>,
        prefetched_bytes: Option<Vec<u8>>,
    ) -> Result<PathBuf, KernelError> {
        let prepared = self
            .prepare_entry(paths, loader, entry, prefetched_bytes)
            .await?;
        self.mount_prepared(bus, entry, central_origin_url, prepared)
            .await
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
        None => PeerCredential::key(&config.paths)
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
            node_seg: crate::zenoh_proto::peer_node_seg(&peer_uid),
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
                    if crate::host::lock::running_central_url(&paths).is_some() {
                        return;
                    }
                    if crate::host::lock::last_central_port(&paths)
                        .is_some_and(|p| !locator.ends_with(&format!(":{p}")))
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    }
                    let _ = super::central::ensure_embedded_in(&paths).await;
                })
            });
            hook
        });
    let zpeer =
        crate::zenoh_net::ZenohPeer::attach(bus.clone(), opened, peer_uid, takeover_hook).await;
    let bind_addr = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
    let (http_listeners, bound_addr) =
        crate::zenoh_net::http_server::bind_http_listeners(bind_addr)
            .await
            .map_err(|message| KernelBootError::Bind {
                addr: bind_addr,
                message,
            })?;
    let http_base_url = crate::locator::local_locator(bound_addr.port());
    let central_proxy = crate::zenoh_net::http_server::CentralProxy::new(&locator, credential);
    let shell_name = config.shell_name;
    let shell_stats_hook = config.shell_stats_hook;
    let peer_bus = bus.clone();
    let inner = Arc::new(KernelRuntimeInner {
        role: NodeRole::Peer,
        url: locator,
        paths: config.paths,
        orchestrator,
        bus,
        shared_state: Some(shared_state),
        mode: RuntimeMode::Peer(PeerState::new(
            &peer_bus,
            http_listeners,
            http_base_url,
            Some(central_proxy),
            shell_name.clone(),
        )),
    });
    if let RuntimeMode::Peer(peer) = &inner.mode {
        let _ = peer.zpeer.set(zpeer);
        let _ = peer.sync_abort.set(spawn_sync_loop(Arc::downgrade(&inner)));
        let _ = peer.resource_report_abort.set(spawn_peer_resource_reporter(
            Arc::downgrade(&inner),
            shell_name,
            shell_stats_hook,
        ));
    }
    Ok(KernelRuntime { inner })
}

fn spawn_peer_resource_reporter(
    weak_inner: std::sync::Weak<KernelRuntimeInner>,
    shell_name: Option<String>,
    shell_stats_hook: Option<ShellStatsHook>,
) -> AbortGuard {
    let handle = tokio::spawn(async move {
        let interval = crate::wasm::RESOURCE_LOG_INTERVAL;
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut warned_unexpected = false;
        loop {
            tick.tick().await;
            let Some(inner) = weak_inner.upgrade() else {
                break;
            };
            let runtime = KernelRuntime { inner };
            if !runtime.connection_ready() {
                continue;
            }
            let rt_bg = runtime.clone();
            let mut local = tokio::task::spawn_blocking(move || rt_bg.local_resource_stats())
                .await
                .unwrap_or_else(|_| crate::wasm::NodeResourceSnapshot {
                    role: NodeRole::Peer,
                    captured_at_ms: crate::wasm::telemetry::now_unix_ms(),
                    process: Some(crate::wasm::sample_self_process_stats()),
                    modules: Vec::new(),
                });
            if let Some(hook) = &shell_stats_hook
                && let Ok(overlay) =
                    tokio::time::timeout(std::time::Duration::from_secs(1), hook()).await
            {
                let proc_stats = local
                    .process
                    .get_or_insert_with(crate::wasm::sample_self_process_stats);
                proc_stats.shell_memory_bytes = overlay.memory_bytes;
                proc_stats.shell_cpu_time_us = overlay.cpu_time_us;
                proc_stats.shell_process_count = overlay.process_count;
            }
            let entry = crate::wasm::ResourceLogEntry::from_snapshot(local, shell_name.clone());
            let Ok(ch) = runtime.module_channel() else {
                continue;
            };
            match tokio::time::timeout(
                std::time::Duration::from_secs(3),
                ch.report_resource_sample(entry),
            )
            .await
            {
                Ok(Ok(())) => {
                    warned_unexpected = false;
                }
                Ok(Err(
                    KernelError::Unavailable(_)
                    | KernelError::Transport(_)
                    | KernelError::Timeout(_),
                ))
                | Err(_) => {}
                Ok(Err(err)) if !warned_unexpected => {
                    warned_unexpected = true;
                    eprintln!("peer: resource sample report failed: {err}");
                }
                Ok(Err(_)) => {}
            }
        }
    });
    AbortGuard(handle.abort_handle())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasm::ModuleManifest;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn matches_entry_is_idempotent_for_dormant_module_without_peer_origin() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let paths = RidePaths::new(tmp.path());
        let orch = crate::wasm::Orchestrator::for_role(NodeRole::Peer);
        let (listeners, addr) = crate::zenoh_net::http_server::bind_http_listeners(
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("bind");
        let peer_state = PeerState::new(
            &orch.bus(),
            listeners,
            crate::locator::local_locator(addr.port()),
            None,
            None,
        );

        let id = "local/dormant-entry";
        let sk = storage_key(id);
        let central_origin = peer_state
            .module_origin_url(&sk)
            .expect("peer gateway origin");
        let entry = PeerModuleEntry {
            id: id.to_string(),
            storage_key: sk.clone(),
            version: "0.1.0".to_string(),
            wasm_sha256: "deadbeef".to_string(),
            wasm_size: 0,
            assets_sha256: None,
            assets_size: 0,
            grants: PermissionGrants::new(),
            manifest: ModuleManifest::new(id).with_wasm("mod.wasm"),
        };

        peer_state.mounted.lock().unwrap().insert(
            id.to_string(),
            MountedModule {
                assets_root: None,
                sandbox_dir: paths.module_sandbox(id),
                peer_origin_url: None,
                central_origin_url: Some(central_origin.clone()),
                peer_entry: entry.clone(),
            },
        );

        assert!(
            peer_state.matches_entry(&orch.bus(), &paths, &entry, Some(&central_origin)),
            "dormant module with peer_origin_url=None must match unchanged entry on resync"
        );
        assert!(
            !peer_state.matches_entry(
                &orch.bus(),
                &paths,
                &entry,
                Some("http://other.localhost:17433"),
            ),
            "changed central_origin_url must trigger remount"
        );
    }
}
