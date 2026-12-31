//! Unified isomorphic kernel runtime: one [`KernelRuntime`] boots either as
//! a Central (when `KernelConfig::remote_url` is `None`) or as a Peer
//! (when `KernelConfig::remote_url` is `Some(url)`).

mod central;
mod peer;
mod sync;

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use central::{CentralState, global_wasm_runtime, init_boot_modules, start_central};
use peer::{PeerState, start_peer};

pub use crate::foundation::SyncedModule;
pub use peer::MountedModule;
pub use sync::{ModuleSyncState, ModulesUpdated, SyncReason};

use crate::auth::PeerCredential;
use crate::host::{DEFAULT_PORT, RidePaths};
use crate::locator::local_locator;
use crate::module::channel::ModuleChannel;
use crate::module::{LoaderContext, ModuleLoader, ModuleReport, ModuleRpcExt};
use crate::wasm::{Bus, HostExtension, KernelError, NodeRole, Orchestrator};

/// Generic flush channel broadcast to mounted peer and embedded-central modules.
pub use crate::foundation::KERNEL_FLUSH_CHANNEL;

/// Async callback provided by a host shell (such as `ride-tauri`) to report
/// attached Shell helper process resource totals (e.g. WebView helpers) during
/// periodic resource sampling.
pub type ShellStatsHook = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = crate::wasm::ShellProcessOverlay> + Send>>
        + Send
        + Sync,
>;

/// Configuration for booting a [`KernelRuntime`].
///
/// `remote_url` is the sole determinant of node role:
/// - `None` => [`NodeRole::Central`] (serves Zenoh router, manages disk modules)
/// - `Some(url)` => [`NodeRole::Peer`] (connects to central, syncs modules into partitioned caches)
#[derive(Clone)]
pub struct KernelConfig {
    pub paths: RidePaths,
    pub remote_url: Option<String>,
    pub bind: SocketAddr,
    pub initial_config: Option<Value>,
    pub remote_secret: Option<String>,
    pub exclusive_lock: bool,
    pub credential: Option<PeerCredential>,
    pub allow_takeover: bool,
    pub connect_id: Option<String>,
    pub extensions: Vec<Arc<dyn HostExtension>>,
    pub shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
    pub shell_name: Option<String>,
    pub shell_stats_hook: Option<ShellStatsHook>,
}

impl Default for KernelConfig {
    fn default() -> Self {
        Self::central(RidePaths::default().root().to_path_buf())
    }
}

impl KernelConfig {
    /// Configuration for a Central node serving `home`.
    pub fn central(home: impl Into<PathBuf>) -> Self {
        Self {
            paths: RidePaths::new(home),
            remote_url: None,
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT),
            initial_config: None,
            remote_secret: None,
            exclusive_lock: false,
            credential: None,
            allow_takeover: false,
            connect_id: None,
            extensions: Vec::new(),
            shared_state: None,
            shell_name: None,
            shell_stats_hook: None,
        }
    }

    /// Reads only `remote_secret` from `<home>/config.json`, when present.
    pub fn central_from_home(home: PathBuf) -> Result<Self, KernelBootError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let obj = crate::shared_config::read_disk_object(&path).map_err(|message| {
            KernelBootError::ConfigParse {
                path: path.clone(),
                message,
            }
        })?;
        let remote_secret = obj
            .get("remote_secret")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut cfg = Self::central(home);
        cfg.remote_secret = remote_secret;
        Ok(cfg)
    }

    /// Configuration for a Peer node connecting to `remote_url`.
    pub fn peer(remote_url: impl Into<String>) -> Self {
        Self {
            paths: RidePaths::default(),
            remote_url: Some(remote_url.into()),
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT),
            initial_config: None,
            remote_secret: None,
            exclusive_lock: false,
            credential: None,
            allow_takeover: true,
            connect_id: None,
            extensions: Vec::new(),
            shared_state: None,
            shell_name: None,
            shell_stats_hook: None,
        }
    }

    /// Peer configuration resolving a running local central URL when `url` is omitted.
    pub fn peer_local(paths: RidePaths, url: Option<String>) -> Self {
        let resolved = url
            .or_else(|| KernelRuntime::running_central_url(&paths))
            .unwrap_or_else(|| local_locator(DEFAULT_PORT));
        Self::peer(resolved).with_paths(paths)
    }

    /// Runtime role derived solely from whether `remote_url` is set.
    pub fn role(&self) -> NodeRole {
        if self.remote_url.is_some() {
            NodeRole::Peer
        } else {
            NodeRole::Central
        }
    }

    pub fn with_paths(mut self, paths: RidePaths) -> Self {
        self.paths = paths;
        self
    }

    pub fn with_bind(mut self, bind: SocketAddr) -> Self {
        self.bind = bind;
        self
    }

    pub fn with_port(mut self, port: u16) -> Self {
        self.bind.set_port(port);
        self
    }

    pub fn with_initial_config(mut self, config: Value) -> Self {
        self.initial_config = Some(config);
        self
    }

    pub fn with_remote_secret(mut self, secret: impl Into<String>) -> Self {
        self.remote_secret = Some(secret.into());
        self
    }

    pub fn with_exclusive_lock(mut self, exclusive: bool) -> Self {
        self.exclusive_lock = exclusive;
        self
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.credential = Some(PeerCredential::Token(Arc::from(token.into())));
        self.allow_takeover = false;
        self
    }

    pub fn with_credential(mut self, credential: PeerCredential) -> Self {
        self.credential = Some(credential);
        self
    }

    pub fn with_takeover(mut self, allow: bool) -> Self {
        self.allow_takeover = allow;
        self
    }

    pub fn with_extensions(mut self, extensions: Vec<Arc<dyn HostExtension>>) -> Self {
        self.extensions = extensions;
        self
    }

    pub fn with_shared_state(
        mut self,
        shared_state: Arc<crate::shared_state::SharedStateStore>,
    ) -> Self {
        self.shared_state = Some(shared_state);
        self
    }

    pub fn with_connect_id(mut self, connect_id: impl Into<String>) -> Self {
        let cid = connect_id.into().trim().to_string();
        self.connect_id = (!cid.is_empty()).then_some(cid);
        self
    }

    pub fn with_shell_name(mut self, name: impl Into<String>) -> Self {
        let clean = name.into().trim().to_string();
        self.shell_name = (!clean.is_empty()).then_some(clean);
        self
    }

    pub fn with_shell_stats_hook(mut self, hook: ShellStatsHook) -> Self {
        self.shell_stats_hook = Some(hook);
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KernelBootError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(
        "ride central is already running{}; stop it first",
        .0.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
    )]
    AlreadyRunning(Option<u32>),

    #[error("invalid {}: {message}", .path.display())]
    ConfigParse { path: PathBuf, message: String },

    #[error("failed to bind {addr}: {message}")]
    Bind { addr: SocketAddr, message: String },

    #[error("wasm runtime error: {0}")]
    Wasm(String),

    #[error("peer auth error: {0}")]
    Auth(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Syncing,
    Connected { module_count: usize },
    Error { message: String },
}

impl ConnectionState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

pub(crate) struct AbortGuard(pub(crate) tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) enum RuntimeMode {
    Central(CentralState),
    Peer(PeerState),
}

pub(crate) struct KernelRuntimeInner {
    pub(crate) role: NodeRole,
    pub(crate) url: String,
    pub(crate) paths: RidePaths,
    pub(crate) orchestrator: Orchestrator,
    pub(crate) bus: Bus,
    pub(crate) shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
    pub(crate) mode: RuntimeMode,
}

impl Drop for KernelRuntimeInner {
    fn drop(&mut self) {
        match &self.mode {
            RuntimeMode::Central(central) => {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    let central = Arc::clone(&central.central);
                    let orchestrator = self.orchestrator.clone();
                    runtime.spawn(async move {
                        central.shutdown().await;
                        let modules = orchestrator.bus().running_modules();
                        futures::future::join_all(modules.iter().map(|m| m.teardown())).await;
                        drop(orchestrator);
                    });
                }
            }
            RuntimeMode::Peer(peer_state) => {
                if let Some(peer) = peer_state.zpeer.get().cloned()
                    && let Ok(runtime) = tokio::runtime::Handle::try_current()
                {
                    runtime.spawn(async move {
                        peer.shutdown().await;
                    });
                }
            }
        }
    }
}

/// Unified isomorphic kernel runtime handle (Central or Peer).
#[derive(Clone)]
pub struct KernelRuntime {
    pub(crate) inner: Arc<KernelRuntimeInner>,
}

pub(crate) struct BootSession {
    pub(crate) session: zenoh::Session,
    pub(crate) node_seg: String,
    pub(crate) connect_id: String,
    pub(crate) network_attached: bool,
}

pub(crate) async fn boot_orchestrator(
    paths: &RidePaths,
    role: NodeRole,
    peer_auth: Option<(PeerCredential, bool)>,
    boot_session: BootSession,
    extensions: Vec<Arc<dyn HostExtension>>,
    shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
    central_auth: Option<crate::auth::AuthGate>,
) -> Result<Orchestrator, String> {
    let wasm = global_wasm_runtime()?
        .clone()
        .with_cache_dir_override(paths.cwasm_cache())
        .with_extensions(extensions);
    let loader_ctx = LoaderContext::new(wasm, paths.clone(), role);
    let loader = Arc::new(ModuleLoader::new(loader_ctx));
    let orchestrator = Orchestrator::with_session(
        role,
        boot_session.session,
        boot_session.node_seg,
        boot_session.connect_id,
        boot_session.network_attached,
    );
    crate::module::mount_module_loader(&orchestrator, loader.clone());
    match peer_auth {
        Some(_) => {
            let store = shared_state
                .or_else(|| crate::shared_state::SharedStateStore::open(paths.state_file()).ok());
            if let Some(store) = store {
                crate::shared_state::mount_shared_state(&orchestrator, store);
            }
            init_boot_modules(&orchestrator, false).await?;
        }
        None => {
            let cfg_store = crate::shared_config::SharedConfigStore::new(paths.config());
            if let Some(auth) = central_auth {
                cfg_store.set_on_reload(move |map| {
                    let secret = map
                        .get("remote_secret")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if let Err(err) = auth.admit(secret) {
                        eprintln!("warning: failed to refresh auth secret on reload: {err}");
                    }
                });
            }
            crate::shared_config::mount_shared_config(&orchestrator, cfg_store);
            if let Some(store) = shared_state {
                crate::shared_state::mount_shared_state(&orchestrator, store);
            }
            let loader_bg = Arc::clone(&loader);
            let orch_bg = orchestrator.clone();
            match tokio::task::spawn_blocking(move || loader_bg.mount_installed(&orch_bg)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => eprintln!("warning: {err}"),
                Err(err) => return Err(format!("module mount worker failed: {err}")),
            }
            init_boot_modules(&orchestrator, true).await?;
        }
    }
    Ok(orchestrator)
}

impl KernelRuntime {
    /// Boots a [`KernelRuntime`], acting as Central when `config.remote_url` is
    /// `None` and as Peer when `config.remote_url` is `Some(...)`.
    pub async fn start(mut config: KernelConfig) -> Result<Self, KernelBootError> {
        match config.remote_url.take() {
            None => start_central(config).await,
            Some(remote_url) => start_peer(config, remote_url).await,
        }
    }

    pub fn running_central_url(paths: &RidePaths) -> Option<String> {
        central::running_central_url(paths)
    }

    pub async fn ensure_embedded() -> Result<String, KernelBootError> {
        central::ensure_embedded_in(&RidePaths::default()).await
    }

    pub async fn ensure_embedded_in(paths: &RidePaths) -> Result<String, KernelBootError> {
        central::ensure_embedded_in(paths).await
    }

    pub fn embedded_orchestrator() -> Option<Orchestrator> {
        central::embedded_orchestrator()
    }

    pub fn role(&self) -> NodeRole {
        self.inner.role
    }

    pub fn port(&self) -> Option<u16> {
        match &self.inner.mode {
            RuntimeMode::Central(central) => central.port,
            RuntimeMode::Peer(_) => None,
        }
    }

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    /// Returns the peer-dialable HTTP(S) URL for this runtime (mapping wildcard
    /// central binds like `0.0.0.0` to loopback `127.0.0.1` / `[::1]`).
    pub fn connectable_url(&self) -> &str {
        match &self.inner.mode {
            RuntimeMode::Central(central) => &central.connectable_url,
            RuntimeMode::Peer(_) => &self.inner.url,
        }
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    pub fn bus(&self) -> &Bus {
        &self.inner.bus
    }

    pub fn shared_state(&self) -> Option<&Arc<crate::shared_state::SharedStateStore>> {
        self.inner.shared_state.as_ref()
    }

    pub fn shutdown(&self) {
        match &self.inner.mode {
            RuntimeMode::Peer(peer) => {
                if let Some(guard) = peer.sync_abort.get() {
                    guard.0.abort();
                }
                if let Some(guard) = peer.resource_report_abort.get() {
                    guard.0.abort();
                }
                if let Some(mut server) = peer
                    .http_server
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    server.shutdown();
                }
            }
            RuntimeMode::Central(central) => {
                central.resource_log_abort.0.abort();
            }
        }
        let zpeer = self.peer_zpeer();
        let central = match &self.inner.mode {
            RuntimeMode::Central(c) => Some(Arc::clone(&c.central)),
            RuntimeMode::Peer(_) => None,
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let orch = self.inner.orchestrator.clone();
            runtime.spawn(async move {
                for id in orch.mounted_modules() {
                    if !id.starts_with("host/") {
                        let _ = orch.unmount(&id).await;
                    }
                }
                if let Some(p) = zpeer {
                    p.shutdown().await;
                }
                if let Some(c) = central {
                    c.shutdown().await;
                }
            });
        }
    }

    pub fn paths(&self) -> &RidePaths {
        &self.inner.paths
    }

    pub(crate) fn peer_zpeer(&self) -> Option<Arc<crate::zenoh_net::ZenohPeer>> {
        match &self.inner.mode {
            RuntimeMode::Peer(peer) => peer.zpeer.get().cloned(),
            RuntimeMode::Central(_) => None,
        }
    }

    pub(crate) fn peer_state(&self) -> Result<&PeerState, KernelError> {
        match &self.inner.mode {
            RuntimeMode::Peer(peer) => Ok(peer),
            RuntimeMode::Central(_) => Err(KernelError::Unavailable(
                "operation is only available on peer runtime".into(),
            )),
        }
    }

    pub fn applied_generation(&self) -> u64 {
        self.peer_state()
            .map(|p| p.applied_generation.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    pub fn modules_updated(&self) -> broadcast::Receiver<ModulesUpdated> {
        self.peer_state()
            .expect("modules_updated is only available on peer runtime")
            .modules_updated_tx
            .subscribe()
    }

    /// Returns the most recent non-blocking sync warning retained by this peer
    /// (e.g. `protocol`/`shells` mismatch or partial hot-reload fault), allowing
    /// late-attaching UIs to surface warnings produced before subscription.
    pub fn last_sync_warning(&self) -> Option<String> {
        self.peer_state()
            .ok()
            .and_then(|p| p.last_sync_warning.borrow().clone())
    }

    pub fn connection_state(&self) -> watch::Receiver<ConnectionState> {
        self.peer_state()
            .expect("connection_state is only available on peer runtime")
            .connection_state
            .subscribe()
    }

    pub fn current_connection_state(&self) -> ConnectionState {
        self.peer_state()
            .map(|p| p.connection_state.borrow().clone())
            .unwrap_or(ConnectionState::Disconnected)
    }

    pub fn connection_ready(&self) -> bool {
        self.peer_state()
            .is_ok_and(|p| p.connection_state.borrow().is_ready())
    }

    /// Returns the isolated host sandbox directory for `id`.
    pub fn module_sandbox_for(&self, id: &str) -> PathBuf {
        self.inner
            .bus
            .module_sandbox_for(id)
            .unwrap_or_else(|| self.inner.paths.module_sandbox(id))
    }

    /// Re-instantiates a synchronized peer module from its partitioned `.wasm` cache.
    pub async fn restart_module(&self, id: &str) -> Result<(), KernelError> {
        let peer = self.peer_state()?;
        let Some(mounted) = peer.mounted_entry(id) else {
            return Err(KernelError::NotFound(format!(
                "module `{id}` is not mounted"
            )));
        };
        let Some(loader) = crate::module::bus_loader(&self.inner.bus) else {
            return Err(KernelError::Transport(
                "peer module loader unavailable".into(),
            ));
        };
        peer.load_or_reload(
            &self.inner.bus,
            &self.inner.paths,
            &loader,
            &mounted.peer_entry,
            mounted.central_origin_url,
            None,
        )
        .await?;
        Ok(())
    }

    pub fn reconnect(&self) {
        if let Some(peer) = self.peer_zpeer() {
            peer.reconnect();
        }
    }

    /// Broadcasts a generic flush signal to mounted modules and any embedded central.
    pub async fn flush(&self) {
        flush_bus(&self.inner.bus).await;
        if self.role() == NodeRole::Peer
            && let Some(orch) = Self::embedded_orchestrator()
        {
            flush_bus(&orch.bus()).await;
        }
    }

    pub fn module_channel(&self) -> Result<ModuleChannel, KernelError> {
        let peer = self.peer_state()?;
        Ok(ModuleChannel::new(
            self.inner.bus.clone(),
            Arc::clone(&peer.module_state),
        ))
    }

    pub fn permission_channel(
        &self,
    ) -> Result<crate::permission_broker::PermissionChannel, KernelError> {
        let peer = self.peer_state()?;
        Ok(crate::permission_broker::PermissionChannel::new(
            self.inner.bus.clone(),
            Arc::clone(&peer.permission_state),
        ))
    }

    pub async fn permissions_pending(
        &self,
    ) -> Result<Vec<crate::permissions::PendingApprovalRequest>, KernelError> {
        self.permission_channel()?.list_pending().await
    }

    pub async fn resolve_permission(
        &self,
        request_id: &str,
        decision: crate::permissions::RuntimeApprovalDecision,
    ) -> Result<bool, KernelError> {
        use crate::permission_broker::PermissionRpcExt;
        self.permission_channel()?
            .resolve_permission(request_id, decision)
            .await
    }

    pub async fn set_permission_grant(
        &self,
        package_id: &str,
        permission: &str,
        decision: crate::permissions::PermissionDecision,
    ) -> Result<ModuleReport, KernelError> {
        use crate::permission_broker::PermissionRpcExt;
        let report = self
            .permission_channel()?
            .set_permission_grant(package_id, permission, decision)
            .await?;
        let _ = self.sync_modules().await;
        Ok(report)
    }

    pub async fn ensure_permission(
        &self,
        package_id: &str,
        request: crate::permissions::PermissionEnsureRequest,
    ) -> Result<crate::permissions::PermissionEnsureResponse, KernelError> {
        use crate::permission_broker::PermissionRpcExt;
        let resp = self
            .permission_channel()?
            .ensure_permission(package_id, request)
            .await?;
        crate::permission_ensure::apply_ensure_response_locally(self.bus(), package_id, &resp);
        Ok(resp)
    }

    async fn sync_if_enabled(&self, report: ModuleReport) -> ModuleReport {
        if report.enabled {
            let _ = self.sync_modules().await;
        }
        report
    }

    pub async fn modules_install(
        &self,
        archive: Vec<u8>,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.install(archive, approve).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    pub async fn modules_install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.install_url(spec, approve).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    async fn sync_if_batch_enabled(
        &self,
        report: crate::module::BatchInstallReport,
    ) -> crate::module::BatchInstallReport {
        if report
            .results
            .iter()
            .any(|item| item.report.as_ref().is_some_and(|r| r.enabled))
        {
            let _ = self.sync_modules().await;
        }
        report
    }

    pub async fn modules_install_batch(
        &self,
        specs: &[String],
    ) -> Result<crate::module::BatchInstallReport, KernelError> {
        let report = self.module_channel()?.install_batch(specs).await?;
        Ok(self.sync_if_batch_enabled(report).await)
    }

    pub async fn modules_install_path(
        &self,
        path: &str,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.install_path(path, approve).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    pub async fn candidate_upgrade(
        &self,
        refresh: bool,
    ) -> Result<crate::module::BatchInstallReport, KernelError> {
        let report = self.module_channel()?.candidate_upgrade(refresh).await?;
        Ok(self.sync_if_batch_enabled(report).await)
    }

    pub async fn modules_rollback(&self, id: &str) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.rollback(id).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    pub async fn modules_set_enabled(
        &self,
        id: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self
            .module_channel()?
            .set_enabled(id, enabled, approve)
            .await?;
        let _ = self.sync_modules().await;
        Ok(report)
    }

    pub async fn modules_remove(&self, id: &str, purge: bool) -> Result<Value, KernelError> {
        let value = self.module_channel()?.remove(id, purge).await?;
        let _ = self.sync_modules().await;
        Ok(value)
    }

    /// Collects Tier-1 resource snapshots for all WASM modules mounted locally
    /// in this runtime (Peer or Central), including on-demand sandbox/code disk sizes.
    pub fn local_resource_stats(&self) -> crate::wasm::NodeResourceSnapshot {
        let mut modules = self.inner.bus.collect_module_resource_stats();
        let peer_sizes: std::collections::HashMap<String, u64> = match &self.inner.mode {
            RuntimeMode::Peer(peer) => peer
                .mounted_entries()
                .into_iter()
                .map(|m| {
                    (
                        m.peer_entry.id,
                        m.peer_entry
                            .wasm_size
                            .saturating_add(m.peer_entry.assets_size),
                    )
                })
                .collect(),
            RuntimeMode::Central(_) => std::collections::HashMap::new(),
        };
        for item in &mut modules {
            let sandbox = self.module_sandbox_for(&item.id);
            item.sandbox_disk_bytes = crate::wasm::telemetry::dir_size_bytes(&sandbox);
            item.code_disk_bytes = match self.inner.role {
                NodeRole::Peer => peer_sizes.get(&item.id).copied().unwrap_or(0),
                NodeRole::Central => {
                    let dirs = crate::module::ModuleDirs::new(&self.inner.paths, &item.id);
                    crate::wasm::telemetry::dir_size_bytes(&dirs.code())
                }
            };
        }
        crate::wasm::NodeResourceSnapshot {
            role: self.inner.role,
            captured_at_ms: crate::wasm::telemetry::now_unix_ms(),
            process: Some(crate::wasm::sample_self_process_stats()),
            modules,
        }
    }

    /// Collects a unified Central + local Peer resource trace snapshot.
    ///
    /// When connected to a remote Central (`!locator_is_loopback(url)`), the
    /// Central snapshot is fetched over the Zenoh network (`ride-network`) via
    /// `kernel/modules#resource_stats`, cleanly separated from local Peer usage.
    pub async fn collect_resource_stats(&self) -> crate::wasm::ClusterResourceSnapshot {
        let runtime = self.clone();
        let local = tokio::task::spawn_blocking(move || runtime.local_resource_stats())
            .await
            .unwrap_or_else(|_| crate::wasm::NodeResourceSnapshot {
                role: self.inner.role,
                captured_at_ms: crate::wasm::telemetry::now_unix_ms(),
                process: Some(crate::wasm::sample_self_process_stats()),
                modules: Vec::new(),
            });
        let central_url = self.url().to_string();
        let is_remote = self.role() == NodeRole::Peer && !crate::locator_is_loopback(&central_url);
        let (central, central_error) = if self.role() == NodeRole::Central {
            (Some(local.clone()), None)
        } else {
            match self.module_channel() {
                Ok(ch) => {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        ch.resource_stats(),
                    )
                    .await
                    {
                        Ok(Ok(snap)) => (Some(snap), None),
                        Ok(Err(err)) => (None, Some(err.reason())),
                        Err(_) => (
                            None,
                            Some("timed out waiting for central resource stats".to_string()),
                        ),
                    }
                }
                Err(err) => (None, Some(err.reason())),
            }
        };
        crate::wasm::ClusterResourceSnapshot {
            is_remote,
            central_url,
            captured_at_ms: crate::wasm::telemetry::now_unix_ms(),
            central,
            central_error,
            local,
        }
    }
}

async fn flush_bus(bus: &crate::wasm::Bus) {
    let _ = bus
        .gather_from(
            crate::wasm::ModuleKey::host("host"),
            Some("host".to_string()),
            KERNEL_FLUSH_CHANNEL,
            b"\"Flush\"".to_vec(),
            crate::wasm::GatherOptions {
                scope: crate::wasm::GatherScope::Local,
                timeout_ms: None,
                trace_id: None,
            },
        )
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::PermissionGrants;
    use crate::wasm::{AsyncApiSpec, ModuleContext, ModuleManifest, WasmModule, WasmRuntime};
    use std::path::Path;

    fn hello_fixture_wasm() -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-module");
        let artifact = dir.join("target/wasm32-wasip3/release/hello_module.wasm");
        if !artifact.is_file() {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for hello-module fixture");
            assert!(
                output.status.success(),
                "hello-module failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("hello-module wasm reads")
    }

    fn prepare_central_notes_wasm(sandbox: &Path) -> Arc<WasmModule> {
        let runtime = WasmRuntime::new().expect("wasm runtime");
        let spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
            "asyncapi": "3.0.0",
            "info": { "title": "notes-central", "version": "0.1.0" },
            "channels": {
                "rpc": {
                    "address": "greeter/api/rpc",
                    "description": "Call notes-central RPC",
                    "x-default-permissions": "approve"
                },
                "updates": {
                    "address": "greeter/api/updates",
                    "description": "Subscribe to notes-central updates",
                    "x-default-permissions": "approve"
                }
            },
            "operations": {
                "serveRpc": {
                    "action": "receive",
                    "channel": { "$ref": "#/channels/rpc" },
                    "x-mode": "request"
                },
                "serveUpdates": {
                    "action": "receive",
                    "channel": { "$ref": "#/channels/updates" },
                    "x-mode": "request_stream"
                }
            }
        }))
        .expect("notes asyncapi");
        let manifest = ModuleManifest::new("local/notes-central")
            .with_asyncapi(spec)
            .expect("compile notes asyncapi");
        let ctx = ModuleContext::new(
            "local/notes-central",
            sandbox.to_path_buf(),
            PermissionGrants::default(),
        );
        Arc::new(
            runtime
                .prepare_module(manifest, ctx, hello_fixture_wasm())
                .expect("prepare central notes-central"),
        )
    }

    #[test]
    fn kernel_config_role_depends_solely_on_remote_url() {
        let central = KernelConfig::central("/tmp/central");
        assert_eq!(central.role(), NodeRole::Central);
        let peer = KernelConfig::peer("http://127.0.0.1:17433");
        assert_eq!(peer.role(), NodeRole::Peer);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peer_boots_without_panic_when_home_has_no_modules() {
        let dir = tempfile::tempdir().unwrap();
        let peer = KernelRuntime::start(
            KernelConfig::peer("http://127.0.0.1:1").with_paths(RidePaths::new(dir.path())),
        )
        .await
        .expect("peer boots");
        assert_eq!(peer.role(), NodeRole::Peer);
        assert!(!peer.connection_ready());
        assert!(peer.current_modules().is_empty());
    }

    async fn start_empty_central() -> (tempfile::TempDir, KernelRuntime) {
        let dir = tempfile::tempdir().unwrap();
        let server = KernelRuntime::start(
            KernelConfig::central(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("empty central starts");
        assert_eq!(server.role(), NodeRole::Central);
        (dir, server)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_peer_syncs_empty_central_to_connected_state() {
        let (dir, server) = start_empty_central().await;
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(RidePaths::new(dir.path())),
        )
        .await
        .expect("peer starts");
        let state = peer
            .sync_modules()
            .await
            .expect("sync against empty central");
        assert_eq!(state, ModuleSyncState::Ready { module_count: 0 });
        assert!(peer.connection_ready());
        assert_eq!(
            peer.current_connection_state(),
            ConnectionState::Connected { module_count: 0 }
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_peer_reports_sync_error_when_central_rejects_auth() {
        let (_dir, server) = start_empty_central().await;
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_token("invalid-token"),
        )
        .await
        .expect("peer starts");
        let mut watch = peer.sync_state();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut observed = watch.borrow().clone();
        while !matches!(observed, ModuleSyncState::Error { .. }) {
            let now = tokio::time::Instant::now();
            assert!(now < deadline, "timed out in sync state {observed:?}");
            let remaining = deadline - now;
            if tokio::time::timeout(remaining, watch.changed())
                .await
                .is_ok()
            {
                observed = watch.borrow_and_update().clone();
            }
        }
        let ModuleSyncState::Error { message } = observed else {
            unreachable!();
        };
        assert!(
            message.contains("unauthorized"),
            "expected unauthorized sync error, got `{message}`"
        );
        assert!(matches!(
            peer.current_connection_state(),
            ConnectionState::Error { .. }
        ));
    }

    struct SeededTestEnv {
        central_home: tempfile::TempDir,
        _peer_home: tempfile::TempDir,
        _seed_src: tempfile::TempDir,
        peer_paths: RidePaths,
        server: KernelRuntime,
    }

    async fn seed_and_serve_module(
        module_json: serde_json::Value,
        files: &[(&str, &[u8])],
        sandboxes: &[(&str, &str, &[u8])],
    ) -> SeededTestEnv {
        let central_home = tempfile::tempdir().unwrap();
        let peer_home = tempfile::tempdir().unwrap();
        let seed_src = tempfile::tempdir().unwrap();

        std::fs::write(seed_src.path().join("module.json"), module_json.to_string()).unwrap();
        for (rel, content) in files {
            let dst = seed_src.path().join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(dst, content).unwrap();
        }

        let central_paths = RidePaths::new(central_home.path());
        let peer_paths = RidePaths::new(peer_home.path());
        crate::module::seed_module_from_dir(&central_paths, seed_src.path()).expect("seed module");

        for (target, id, content) in sandboxes {
            let root = if *target == "peer" {
                &peer_paths
            } else {
                &central_paths
            };
            let sandbox = root.module_sandbox(id);
            std::fs::create_dir_all(&sandbox).unwrap();
            std::fs::write(sandbox.join("identity"), content).unwrap();
        }

        let server = KernelRuntime::start(
            KernelConfig::central(central_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("central starts");
        central_paths
            .copy_local_auth_to(&peer_paths)
            .expect("copy local auth");
        SeededTestEnv {
            central_home,
            _peer_home: peer_home,
            _seed_src: seed_src,
            peer_paths,
            server,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_syncs_wasm_and_assets_from_central_into_cache() {
        let wasm = crate::module::test_http_echo_wasm();
        let expected_sha = crate::module::sha256_hex(&wasm);
        let env = seed_and_serve_module(
            serde_json::json!({
                "id": "local/assets-mod",
                "version": "0.4.0",
                "protocol": "0.1.2",
                "wasm": "mod.wasm",
                "assets": "ui"
            }),
            &[("mod.wasm", &wasm), ("ui/index.txt", b"asset-payload")],
            &[],
        )
        .await;

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.peer_paths.clone()),
        )
        .await
        .expect("peer starts");
        let sync_state = peer.sync_modules().await.expect("sync returns ok");
        assert!(peer.connection_ready());
        assert_eq!(sync_state, ModuleSyncState::Ready { module_count: 1 });
        let modules = peer.current_modules();
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].id, "local/assets-mod");
        assert_eq!(modules[0].wasm_sha256, expected_sha);
        assert!(
            env.peer_paths
                .peer_blob_cache()
                .join(&expected_sha)
                .is_file(),
            "peer wasm must be stored in partitioned peer_blob_cache"
        );
        let peer_origin = modules[0]
            .peer_origin_url
            .as_ref()
            .expect("peer_origin_url populated");
        assert_eq!(
            modules[0].central_origin_url.as_deref(),
            Some(peer_origin.as_str())
        );
        let peer_resp = reqwest::get(format!("{peer_origin}/asset-text"))
            .await
            .expect("GET peer /asset-text");
        assert_eq!(peer_resp.status(), reqwest::StatusCode::OK);
        assert_eq!(peer_resp.text().await.unwrap(), "asset-payload");
    }

    fn notes_peer_manifest() -> serde_json::Value {
        serde_json::json!({
            "id": "local/notes-peer",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "notes_peer.wasm",
            "assets": "ui",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "notes-peer", "version": "0.4.0" },
                "channels": {
                    "centralRpc": { "address": "greeter/api/rpc" },
                    "centralUpdates": { "address": "greeter/api/updates" },
                    "flush": { "address": KERNEL_FLUSH_CHANNEL }
                },
                "operations": {
                    "callCentral": { "action": "send", "channel": { "$ref": "#/channels/centralRpc" }, "x-mode": "request", "x-optional": true },
                    "callUpdates": { "action": "send", "channel": { "$ref": "#/channels/centralUpdates" }, "x-mode": "request_stream", "x-optional": true },
                    "onFlush": { "action": "receive", "channel": { "$ref": "#/channels/flush" }, "x-mode": "gather", "x-locality": "local" }
                }
            }
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn custom_module_syncs_peer_wasm_assets_isolates_sandbox_and_dispatches_scoped_calls() {
        let wasm = hello_fixture_wasm();
        let env = seed_and_serve_module(
            notes_peer_manifest(),
            &[
                ("notes_peer.wasm", &wasm),
                ("ui/index.html", b"<html>notes</html>"),
            ],
            &[
                ("central", "local/notes-central", b"central-notes-id"),
                ("peer", "local/notes-peer", b"peer-notes-id"),
            ],
        )
        .await;
        let central_sandbox =
            RidePaths::new(env.central_home.path()).module_sandbox("local/notes-central");
        env.server
            .orchestrator()
            .mount(prepare_central_notes_wasm(&central_sandbox))
            .await
            .expect("central notes wasm mounts");

        let peer_sandbox = env.peer_paths.module_sandbox("local/notes-peer");

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.peer_paths.clone()),
        )
        .await
        .expect("peer starts");
        peer.modules_set_enabled(
            "local/notes-peer",
            true,
            &[
                "greeter/api/rpc".to_string(),
                "greeter/api/updates".to_string(),
            ],
        )
        .await
        .expect("approve notes-peer channel permissions");
        let sync_state = peer.sync_modules().await.expect("custom module syncs");
        assert_eq!(sync_state, ModuleSyncState::Ready { module_count: 1 });
        assert!(peer.connection_ready());

        // Isolated per-module sandbox and cached /assets on peer.
        assert_eq!(peer.module_sandbox_for("local/notes-peer"), peer_sandbox);
        let synced = peer.current_modules();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].id, "local/notes-peer");
        assert_eq!(synced[0].sandbox_dir, peer_sandbox);
        let assets_sha = synced[0]
            .assets_sha256
            .as_deref()
            .expect("assets_sha256 present");
        let cached_assets =
            crate::module::cache::assets_cache_dir(&env.peer_paths.peer_assets_cache(), assets_sha)
                .expect("cached assets dir");
        assert_eq!(
            std::fs::read_to_string(cached_assets.join("index.html")).unwrap(),
            "<html>notes</html>"
        );
        // Non-HTTP module has no local peer_origin_url and returns 404 through gateway.
        assert!(synced[0].peer_origin_url.is_none());
        let central_proxy_origin = synced[0]
            .central_origin_url
            .as_deref()
            .expect("central_origin_url present");
        let resp = reqwest::get(format!("{central_proxy_origin}/index.html"))
            .await
            .expect("GET non-HTTP module");
        assert_eq!(resp.status(), reqwest::StatusCode::NOT_FOUND);

        // Generic flush invokes peer WASM inside its sandbox.
        peer.flush().await;
        assert_eq!(
            std::fs::read_to_string(peer_sandbox.join("flushed")).unwrap(),
            "peer-notes-id"
        );

        // Targeted bus request -> central module directly over the Zenoh bus.
        let caller = crate::wasm::ModuleKey::new("local/notes-peer");
        let central_target = crate::wasm::ModuleKey::new("local/notes-central");
        let opts = |target: crate::wasm::ModuleKey| crate::wasm::RequestOptions {
            node: crate::wasm::RequestNode::Auto,
            allow_draining: false,
            target: Some(target),
            timeout_ms: Some(10_000),
            trace_id: None,
        };
        let rpc_raw = peer
            .bus()
            .request_typed(
                caller.clone(),
                Some("local".to_string()),
                "greeter/api/rpc",
                serde_json::to_vec(&serde_json::json!({ "ping": 42 })).unwrap(),
                opts(central_target.clone()),
                false,
            )
            .await
            .expect("bus request succeeds");
        let rpc_reply: Value = serde_json::from_slice(&rpc_raw).unwrap();
        assert_eq!(rpc_reply["identity"], "central-notes-id");
        assert_eq!(rpc_reply["caller"], "local/notes-peer");
        assert_eq!(rpc_reply["request"]["ping"], 42);

        // Permission denial when an unprivileged module calls a protected subscribed channel.
        let denied = peer
            .bus()
            .request_typed(
                crate::wasm::ModuleKey::new("local/unprivileged"),
                Some("local".to_string()),
                "greeter/api/rpc",
                serde_json::to_vec(&serde_json::json!({ "secret": true })).unwrap(),
                opts(central_target.clone()),
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(denied.code(), "forbidden");
        // Targeted bus request_stream receives chunk directly over Zenoh.
        let (responder, mut stream) = peer
            .bus()
            .request_stream_typed(
                caller,
                Some("local".to_string()),
                "greeter/api/updates",
                Vec::new(),
                opts(central_target),
                false,
            )
            .await
            .expect("bus request_stream succeeds");
        assert_eq!(responder.as_str(), "local/notes-central");
        let chunk = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            futures::StreamExt::next(&mut stream),
        )
        .await
        .expect("stream event arrives")
        .expect("stream stays open")
        .expect("stream chunk ok");
        let payload: Value = serde_json::from_slice(&chunk).unwrap();
        assert_eq!(payload["identity"], "central-notes-id");
        drop(stream);
    }

    async fn start_empty_central_and_peer() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        KernelRuntime,
        KernelRuntime,
    ) {
        let central_home = tempfile::tempdir().unwrap();
        let peer_home = tempfile::tempdir().unwrap();
        let central_paths = RidePaths::new(central_home.path());
        let peer_paths = RidePaths::new(peer_home.path());
        let server = KernelRuntime::start(
            KernelConfig::central(central_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("central starts");
        central_paths
            .copy_local_auth_to(&peer_paths)
            .expect("copy local auth");
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(peer_paths),
        )
        .await
        .expect("peer starts");
        (central_home, peer_home, server, peer)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_drop_triggers_zenoh_shutdown() {
        let (_central_home, _peer_home, _server, peer) = start_empty_central_and_peer().await;

        let zpeer = match &peer.inner.mode {
            RuntimeMode::Peer(state) => state.zpeer.get().cloned().expect("peer has zpeer"),
            RuntimeMode::Central(_) => unreachable!("expected peer runtime"),
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !zpeer.is_linked() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(zpeer.is_linked(), "peer should link before drop");

        drop(peer);

        let shutdown_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while zpeer.is_linked() && tokio::time::Instant::now() < shutdown_deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            !zpeer.is_linked(),
            "dropping peer runtime should trigger ZenohPeer shutdown"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_shutdown_stops_peer_http_server_even_with_surviving_clone() {
        let wasm = crate::module::test_http_echo_wasm();
        let env = seed_and_serve_module(
            serde_json::json!({
                "id": "local/shutdown-web",
                "version": "0.1.0",
                "protocol": "0.1.2",
                "wasm": "mod.wasm",
                "assets": "ui"
            }),
            &[("mod.wasm", &wasm), ("ui/index.txt", b"alive")],
            &[],
        )
        .await;
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.peer_paths.clone()),
        )
        .await
        .expect("peer starts");
        peer.sync_modules().await.expect("sync ok");
        let peer_origin = peer.current_modules()[0]
            .peer_origin_url
            .clone()
            .expect("peer origin");
        let resp = reqwest::get(format!("{peer_origin}/asset-text"))
            .await
            .expect("GET before shutdown");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        let surviving_clone = peer.clone();
        peer.shutdown();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            match reqwest::get(format!("{peer_origin}/asset-text")).await {
                Err(_) => break,
                Ok(_) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Ok(r) => panic!(
                    "peer HTTP server remained alive after shutdown: {}",
                    r.status()
                ),
            }
        }
        drop(surviving_clone);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn isomorphic_http_module_syncs_signed_origin_on_peer_gateway() {
        let wasm = crate::module::test_http_echo_wasm();
        let env = seed_and_serve_module(
            serde_json::json!({
                "id": "local/central-web",
                "version": "0.1.0",
                "protocol": "0.1.2",
                "wasm": "mod.wasm",
                "assets": "ui"
            }),
            &[("mod.wasm", &wasm), ("ui/index.txt", b"central")],
            &[],
        )
        .await;

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.peer_paths.clone()),
        )
        .await
        .expect("peer starts");
        peer.sync_modules().await.expect("peer sync ok");

        let synced = peer.current_modules();
        assert_eq!(synced.len(), 1);
        let entry = &synced[0];
        assert_eq!(entry.id, "local/central-web");
        assert!(entry.peer_origin_url.is_some());
        assert!(!entry.wasm_sha256.is_empty());
        assert!(peer.bus().is_mounted("local/central-web"));
        let central_origin = entry
            .central_origin_url
            .as_deref()
            .expect("central_origin_url populated");
        assert_eq!(entry.peer_origin_url.as_deref(), Some(central_origin));
        let resp = reqwest::get(format!("{central_origin}/asset-text"))
            .await
            .expect("GET signed gateway origin");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "central");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_resync_recovers_when_both_wasm_and_assets_caches_are_evicted() {
        let wasm = crate::module::test_http_echo_wasm();
        let env = seed_and_serve_module(
            serde_json::json!({
                "id": "local/recover-both",
                "version": "0.1.0",
                "protocol": "0.1.2",
                "wasm": "mod.wasm",
                "assets": "ui"
            }),
            &[("mod.wasm", &wasm), ("ui/index.txt", b"recovered")],
            &[],
        )
        .await;
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.peer_paths.clone()),
        )
        .await
        .expect("peer starts");
        peer.sync_modules().await.expect("initial sync");

        // Evict BOTH peer_blob_cache and peer_assets_cache (and cwasm cache) so
        // prepare_one_module must recover both caches cleanly.
        let _ = std::fs::remove_dir_all(env.peer_paths.peer_blob_cache());
        let _ = std::fs::remove_dir_all(env.peer_paths.peer_assets_cache());
        let _ = std::fs::remove_dir_all(env.peer_paths.cwasm_cache());

        let loader = crate::module::bus_loader(peer.bus()).expect("peer loader");
        let entry = peer
            .module_channel()
            .expect("channel")
            .peer_manifest()
            .await
            .expect("manifest")
            .modules
            .into_iter()
            .find(|m| m.id == "local/recover-both")
            .expect("entry present");
        let central_origin = peer.current_modules()[0].central_origin_url.clone();
        let prepared = peer
            .prepare_one_module(&loader, &entry)
            .await
            .expect("prepare_one_module recovers both wasm and assets");
        peer.peer_state()
            .expect("peer state")
            .mount_prepared(peer.bus(), &entry, central_origin, prepared)
            .await
            .expect("mount_prepared succeeds after recovery");

        let peer_origin = peer.current_modules()[0]
            .peer_origin_url
            .clone()
            .expect("peer origin");
        let resp = reqwest::get(format!("{peer_origin}/asset-text"))
            .await
            .expect("GET recovered peer origin");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "recovered");
    }

    fn topo_manifest(
        id: &str,
        body: &str,
        authority: Option<&str>,
        requires: Option<&str>,
    ) -> serde_json::Value {
        let mut channels = serde_json::Map::new();
        let mut operations = serde_json::Map::new();
        if let Some(addr) = authority {
            channels.insert(
                "srv".into(),
                serde_json::json!({ "address": addr, "x-default-permission": "allow" }),
            );
            operations.insert(
                "serve".into(),
                serde_json::json!({
                    "action": "receive",
                    "channel": { "$ref": "#/channels/srv" },
                    "x-mode": "request"
                }),
            );
        }
        if let Some(addr) = requires {
            channels.insert("req".into(), serde_json::json!({ "address": addr }));
            operations.insert(
                "call".into(),
                serde_json::json!({
                    "action": "send",
                    "channel": { "$ref": "#/channels/req" },
                    "x-mode": "request"
                }),
            );
        }
        let mut manifest = serde_json::json!({
            "id": id,
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": id, "version": "0.1.0" },
                "channels": channels,
                "operations": operations,
            }
        });
        if !body.is_empty() {
            manifest["assets"] = serde_json::json!("ui");
        }
        manifest
    }

    fn seed_topo_module(
        central_paths: &RidePaths,
        id: &str,
        wasm: &[u8],
        body: &str,
        authority: Option<&str>,
        requires: Option<&str>,
    ) -> tempfile::TempDir {
        let manifest = topo_manifest(id, body, authority, requires);
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("module.json"), manifest.to_string()).unwrap();
        std::fs::write(src.path().join("mod.wasm"), wasm).unwrap();
        if !body.is_empty() {
            std::fs::create_dir_all(src.path().join("ui")).unwrap();
            std::fs::write(src.path().join("ui/index.txt"), body.as_bytes()).unwrap();
        }
        crate::module::seed_module_from_dir(central_paths, src.path()).expect("seed module");
        src
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_sync_concurrently_prepares_modules_in_topological_order_and_prunes_stale_cwasm() {
        let wasm_alpha = crate::module::test_http_echo_wasm();
        let mut wasm_beta = wasm_alpha.clone();
        // Append a valid WASM custom section so alpha and beta have distinct digests.
        wasm_beta.extend_from_slice(&[0x00, 0x06, 0x01, b'x', b'b', b'e', b't', b'a']);
        assert_ne!(
            crate::foundation::sha256_hex(&wasm_alpha),
            crate::foundation::sha256_hex(&wasm_beta)
        );
        let invalid_wasm = b"not-valid-wasm-component".to_vec();

        let central_home = tempfile::tempdir().unwrap();
        let peer_home = tempfile::tempdir().unwrap();
        let central_paths = RidePaths::new(central_home.path());
        let peer_paths = RidePaths::new(peer_home.path());

        let _seed_dirs = [
            seed_topo_module(
                &central_paths,
                "local/sync-alpha",
                &wasm_alpha,
                "alpha",
                Some("alpha/api/ping"),
                None,
            ),
            seed_topo_module(
                &central_paths,
                "local/sync-beta",
                &wasm_beta,
                "beta",
                None,
                Some("alpha/api/ping"),
            ),
        ];

        let server = KernelRuntime::start(
            KernelConfig::central(central_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("central starts");
        central_paths
            .copy_local_auth_to(&peer_paths)
            .expect("copy local auth");

        std::fs::create_dir_all(peer_paths.cwasm_cache()).unwrap();
        let stale_digest = crate::foundation::sha256_hex(b"stale-peer-cwasm");
        let stale_cwasm = peer_paths.cwasm_cache().join(format!(
            "{}{stale_digest}.cwasm",
            crate::wasm::cwasm_file_prefix()
        ));
        std::fs::write(&stale_cwasm, b"stale").unwrap();

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(peer_paths.clone()),
        )
        .await
        .expect("peer starts");
        let state = peer.sync_modules().await.expect("peer sync ok");
        assert_eq!(state, ModuleSyncState::Ready { module_count: 2 });

        for (id, expected) in [("local/sync-alpha", "alpha"), ("local/sync-beta", "beta")] {
            let entry = peer
                .current_modules()
                .into_iter()
                .find(|m| m.id == id)
                .expect("module synced");
            let origin = entry.peer_origin_url.expect("peer origin url");
            let resp = reqwest::get(format!("{origin}/asset-text"))
                .await
                .expect("GET module origin");
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
            assert_eq!(resp.text().await.unwrap(), expected);
        }
        assert!(
            !stale_cwasm.exists(),
            "stale .cwasm must be pruned after peer sync completes"
        );

        // Exercise peer-side JoinSet failure cascade (`drop(rx)`): broken upstream
        // fails prepare_one_module, so blocked dependent must be skipped with warning.
        let broken_sha = crate::foundation::sha256_hex(&invalid_wasm);
        crate::module::cache::peer_blob_cas(&peer_paths)
            .write_verified(&broken_sha, &invalid_wasm)
            .unwrap();
        let broken_manifest = ModuleManifest::parse(
            &topo_manifest("local/sync-broken", "", Some("broken/api/ping"), None).to_string(),
        )
        .unwrap();
        let blocked_manifest = ModuleManifest::parse(
            &topo_manifest("local/sync-blocked", "", None, Some("broken/api/ping")).to_string(),
        )
        .unwrap();
        let cascade_entries = vec![
            crate::module::PeerModuleEntry {
                id: "local/sync-broken".into(),
                storage_key: crate::module::storage_key("local/sync-broken"),
                version: "0.1.0".into(),
                wasm_sha256: broken_sha,
                wasm_size: invalid_wasm.len() as u64,
                assets_sha256: None,
                assets_size: 0,
                grants: PermissionGrants::new(),
                manifest: broken_manifest,
            },
            crate::module::PeerModuleEntry {
                id: "local/sync-blocked".into(),
                storage_key: crate::module::storage_key("local/sync-blocked"),
                version: "0.1.0".into(),
                wasm_sha256: crate::foundation::sha256_hex(&wasm_alpha),
                wasm_size: wasm_alpha.len() as u64,
                assets_sha256: None,
                assets_size: 0,
                grants: PermissionGrants::from([(
                    "broken/api/ping".to_string(),
                    crate::permissions::PermissionDecision::Allow,
                )]),
                manifest: blocked_manifest,
            },
        ];
        let (inv, warnings) = peer
            .reconcile_modules(&cascade_entries)
            .await
            .expect("reconcile completes with warnings");
        assert!(inv.is_empty(), "neither broken nor blocked should mount");
        assert!(
            warnings.iter().any(|w| w.contains("local/sync-blocked")
                && w.contains("skipped because required dependency `local/sync-broken`")),
            "expected cascade skip warning, got: {warnings:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_aborts_resource_background_tasks_with_surviving_clones() {
        let (_central_home, _peer_home, server, peer) = start_empty_central_and_peer().await;
        let _surviving_server = server.clone();
        let _surviving_peer = peer.clone();

        peer.shutdown();
        server.shutdown();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let peer_done = match &peer.inner.mode {
                RuntimeMode::Peer(p) => p
                    .resource_report_abort
                    .get()
                    .is_some_and(|g| g.0.is_finished()),
                RuntimeMode::Central(_) => false,
            };
            let central_done = match &server.inner.mode {
                RuntimeMode::Central(c) => c.resource_log_abort.0.is_finished(),
                RuntimeMode::Peer(_) => false,
            };
            if peer_done && central_done {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected resource tasks aborted after shutdown (peer_done={peer_done}, central_done={central_done})"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}
